//! What a setup tells `bdi`: the shape of the config file, what each setting
//! means, and what `bdi` refuses to read.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::TimeDelta;

use ratatui::style::Color;
use regex_lite::{Captures, Regex};
use serde::{Deserialize, Serialize};

use crate::model::join::BeadKey;
use crate::model::types::Bead;
use crate::view::row::{Cell, Layout};

mod views;
pub use views::View;

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub roots: Roots,
    #[serde(default)]
    pub badges: Vec<Badge>,
    #[serde(default)]
    pub views: Vec<View>,
    #[serde(default)]
    pub anomalies: Anomalies,
    #[serde(default)]
    pub join: Join,
    #[serde(default)]
    pub delivery: Delivery,
    #[serde(default)]
    pub a2ui: A2ui,
    #[serde(default)]
    pub changes: Changes,
    #[serde(default)]
    pub watcher: Watcher,
    #[serde(default)]
    pub gates: Gates,
    #[serde(default)]
    pub web: Web,
    #[serde(default)]
    pub bd: Bd,
    #[serde(default)]
    pub tui: Tui,
    #[serde(default)]
    pub theme: Theme,
    #[serde(default)]
    pub tail: Tail,
    #[serde(default)]
    pub row: Layout,
    #[serde(default)]
    pub dolt: Dolt,
    /// The herdr app's terminals, read through `hc` beside herdr's panes.
    /// Read only where this table is written, because every `hc` command
    /// starts the app's core where none is running.
    #[serde(default)]
    pub hc: Option<Hc>,
    /// Which of `projects` this run reads, and what chose them. The rest stay
    /// here rather than being dropped: a pane is placed by which configured
    /// project holds its directory, whether or not that project is read.
    #[serde(skip)]
    pub scope: Scope,
    /// git could not be run, so the projects here are named after the
    /// directories their trackers sit at the top of rather than after
    /// remotes.
    ///
    /// Discovery sets it and nothing else does, so it is only ever true of
    /// the one project a run with no config file draws: a file names its own
    /// projects, and `BDI_PROJECT` names the discovered one outright. That is
    /// also why a config the reader writes mid-run cannot carry it stale —
    /// where this is true there is no file to re-read.
    ///
    /// Like `scope`, a fact about how this run's config came to be rather
    /// than anything a config file could carry.
    #[serde(skip)]
    pub named_without_git: bool,
}

/// The projects a run reads, out of every one the config names, and what
/// decided it. A function of the config, the directory `bdi` was started in
/// and the command line — never a value the config file can carry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Scope {
    /// Every configured project: nothing asked for fewer, and no project
    /// holds the directory `bdi` was started in.
    #[default]
    Everything,
    /// The projects `--project` named. The reader typed them, so the screen
    /// says nothing about the ones left out.
    Asked(Vec<String>),
    /// The project holding the directory `bdi` was started in, and any the
    /// roots named on the command line widened the read set to. The reader
    /// did not type this one, so the screen says the directory chose.
    Directory {
        project: String,
        widened: Vec<String>,
    },
}

impl Scope {
    pub fn reads(&self, name: &str) -> bool {
        match self {
            Scope::Everything => true,
            Scope::Asked(named) => named.iter().any(|n| n == name),
            Scope::Directory { project, widened } => {
                project == name || widened.iter().any(|n| n == name)
            }
        }
    }

    /// Whether this scope would take `name` in were it asked to: only a
    /// scope the directory chose widens, since one the reader typed says
    /// what to read.
    pub fn widens_to(&self, name: &str) -> bool {
        matches!(self, Scope::Directory { .. }) && !self.reads(name)
    }

    /// Take `name` in where [`Self::widens_to`] says it would, and say
    /// whether it did.
    pub fn widen_to(&mut self, name: &str) -> bool {
        if !self.widens_to(name) {
            return false;
        }
        if let Scope::Directory { widened, .. } = self {
            widened.push(name.to_string());
        }
        true
    }
}

/// An unknown key is refused rather than dropped, which is serde's default.
/// A project entry is the one place a reader hand-writes the name of a
/// mechanism, and a key `bdi` silently ignores is read as the default — so a
/// misspelling, or a config written against a key that has since gone, would
/// have its tracker read in an environment it asked not to be read in.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub name: String,
    /// The project's checkout, which bd finds its tracker from. A project on
    /// a server names a `database` instead, and this is then the directory
    /// `bdi` keeps for that database, which [`Config::keeping_trackers_in`]
    /// fills in.
    #[serde(default)]
    pub path: PathBuf,
    /// The tracker's database on the server `[dolt]` names, for a host with
    /// no checkout of the project.
    #[serde(default)]
    pub database: Option<String>,
    /// The user this project's database is read as, where it is not the one
    /// `[dolt]` names.
    #[serde(default)]
    pub user: Option<String>,
    /// Where the tracker sits on its server, settled from `database`, `user`
    /// and `[dolt]` once the whole config has been read.
    #[serde(skip)]
    pub server: Option<Server>,
    /// Whether this checkout's tracker is on the server `[dolt]` names.
    ///
    /// Per project because `[dolt]` is one server and the checkouts may be on
    /// several, or on none.
    #[serde(default)]
    pub on_dolt_server: bool,
    /// Where bd reaches the server this checkout's tracker is on, settled
    /// from `on_dolt_server` and `[dolt]` once the whole config has been read.
    #[serde(skip)]
    pub address: Option<Address>,
    /// A command that runs another command in the environment this project's
    /// tracker is read in — `direnv exec .`, `nix develop -c`, `mise exec --`.
    /// `bdi` appends the probe that reads the environment back, so the config
    /// names the wrapper and nothing else.
    ///
    /// A project naming none is read in the environment `bdi` itself runs in,
    /// and nothing is run to find that out.
    #[serde(default)]
    pub environment_command: Option<Command>,
    /// A command whose stdout is this tracker's password, never the password
    /// itself. The rung for a setup whose only exotic need is the credential:
    /// its stdout is captured where an environment command's argv is visible
    /// to `ps`, so it stays rather than folding into one.
    #[serde(default)]
    pub credential_command: Option<String>,
    /// The prefix this project's tracker gives its beads, as `bd init
    /// --prefix` takes it. It says which project holds a bead id before that
    /// project's tracker has answered, where nothing can learn the prefix
    /// from its beads.
    #[serde(default)]
    pub prefix: Option<String>,
    /// Whether this project asks for itself every interval, or leaves saying
    /// its work has moved to whatever reports for it on the inbound channel.
    ///
    /// Per project because a producer is per tracker: a consumer filtered to
    /// one project's database covers that project and no other, and a setup
    /// that has deployed one for some of its trackers should not have to poll
    /// all of them or none.
    #[serde(default)]
    pub poll: Poll,
    /// Whether every writer to this tracker keeps bd's events journal, so
    /// that `bdi watch` passes its records on.
    ///
    /// A claim, as `poll = false` is, because bd cannot tell a reader whether
    /// the other writers keep one. Off unless the setup says so. Where it is
    /// on, every bd `bdi` runs against the tracker keeps the journal, so
    /// `bdi`'s own writes are not the gap.
    #[serde(default)]
    pub events_journal: bool,
    /// Where this tracker's `bd serve` listens, as `bd serve --addr` takes it,
    /// so that `bdi watch` follows its event stream and hears of every write
    /// to the tracker as it happens.
    #[serde(default)]
    pub serve: Option<SocketAddr>,
    /// Badges this project draws in place of the ones `[[badges]]` names, for
    /// the keys it names and no others.
    ///
    /// A link template on a shared badge cannot name a repository or a host,
    /// so a fleet-wide list cannot give one project's `delivery_pr` its own
    /// destination. This is where that project says so, while every key it
    /// stays silent about keeps drawing what the shared list says.
    #[serde(default)]
    pub badges: Vec<Badge>,
    /// The GitHub repository a gate in this tracker waits in where the gate
    /// names none, as `OWNER/REPO` or `HOST/OWNER/REPO`.
    ///
    /// bd asks gh about such a gate from the checkout it runs in, so a
    /// project read through its checkout that names none takes the
    /// repository gh would pick from the checkout's remotes. A project on a
    /// server has no checkout, so this is the only way it has one.
    #[serde(default)]
    pub repo: Option<String>,
    /// Where this project is worked: the place it names, in each working
    /// tree git lists for its repository. Measured rather than configured, so
    /// nothing written by hand can outrank what git says.
    #[serde(skip)]
    pub worktrees: Vec<PathBuf>,
}

/// How a project is kept current: by its own poll, by a producer on the
/// inbound channel, or by its poll until a producer takes over.
///
/// A producer replaces the poll rather than backing it up. A poll that came
/// back when a producer went quiet would hide the very failure the reader
/// needs to see, so a project a producer has covered lapses instead, and the
/// screen says so.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(from = "bool")]
pub enum Poll {
    /// Polls until a producer says it covers the project, and not after.
    /// What a project saying nothing about `poll` and naming no `serve` does.
    #[default]
    UntilCovered,
    /// `poll = true`: the reader chose the poll, and keeps it under cover.
    /// Also what a project naming `serve` and saying nothing about `poll`
    /// does.
    Always,
    /// `poll = false`: a claim that something else reports this project's
    /// changes, from the run's first read.
    Never,
}

impl Poll {
    /// How a project kept current as this says is kept current beside the
    /// bd serve at `serve`, where it names one.
    ///
    /// bd serve's stream carries only the writes bd journalled, and bd
    /// journals a write only where the process making it asks bd to. So the
    /// stream cannot stand in for the poll, and a project naming one keeps
    /// its poll unless it says otherwise.
    fn beside(self, serve: Option<SocketAddr>) -> Self {
        match (self, serve) {
            (Poll::UntilCovered, Some(_)) => Poll::Always,
            (poll, _) => poll,
        }
    }
}

impl From<bool> for Poll {
    fn from(polls: bool) -> Self {
        if polls {
            Poll::Always
        } else {
            Poll::Never
        }
    }
}

/// A program and its arguments, written either way round.
///
/// A line is what almost every wrapper wants — `direnv exec .` is three words
/// and no argument holds a space — so that is what the common case writes.
/// It is split on whitespace and nothing else: no quotes are honoured, and a
/// config relying on them would have `bdi` run an argv the reader did not
/// write, which is the class of silent wrong answer this key exists to close.
///
/// So an argument that holds a space is written as a list, where each entry
/// is one argument whatever is inside it:
///
/// ```toml
/// environment_command = ["nix", "develop", ".#dev shell", "-c"]
/// ```
///
/// The exotic case pays a more precise config and the common one pays
/// nothing, rather than every reader learning a quoting rule for a space
/// almost none of them has.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Command {
    Line(String),
    Words(Vec<String>),
}

impl Command {
    /// The program and its arguments, in order.
    pub fn words(&self) -> Vec<&str> {
        match self {
            Command::Line(line) => line.split_whitespace().collect(),
            Command::Words(words) => words.iter().map(String::as_str).collect(),
        }
    }

    /// Whether it names no program at all, which the config refuses. `bdi`
    /// appends its own probe, so an empty command would run that probe alone
    /// — reading the project in `bdi`'s environment while its config says it
    /// was read in its own.
    ///
    /// A list is the way to write an empty *word*, not only an empty command:
    /// `[""]` has an entry and still names nothing, where a line cannot,
    /// because splitting on whitespace never yields one. So it is the first
    /// word that has to be there rather than any word.
    pub fn names_no_program(&self) -> bool {
        self.words()
            .first()
            .is_none_or(|program| program.is_empty())
    }
}

impl Project {
    /// How deeply this project holds a directory, or nothing where it holds
    /// it at all: the depth of the deepest working tree the directory sits
    /// under, so a project inside another wins the paths they share.
    pub fn holds(&self, path: &Path) -> Option<usize> {
        if self.server.is_some() {
            return None;
        }
        std::iter::once(&self.path)
            .chain(&self.worktrees)
            .filter(|tree| path.starts_with(tree))
            .map(|tree| tree.components().count())
            .max()
    }

    /// How this entry reaches its tracker. Two entries that reach alike read
    /// the same tracker.
    pub fn reach(&self) -> Reach {
        Reach {
            path: self.path.clone(),
            environment_command: self
                .environment_command
                .as_ref()
                .map(|command| command.words().into_iter().map(str::to_string).collect()),
            server: self.server.clone(),
            address: self.address.clone(),
        }
    }
}

/// The directory a project's tracker is read in, the environment command it
/// is read through, the server it sits on where it has no checkout, and where
/// its checkout's server listens where the config says: what decides which
/// tracker bd reaches.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Reach {
    pub path: PathBuf,
    pub environment_command: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Server>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<Address>,
}

/// How `bdi` reads the herdr app's terminals.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Hc {
    /// The label on a terminal that holds the agent session running in it.
    /// Without it, a terminal is joined by its address alone.
    pub session_label: Option<String>,
}

/// The Dolt server that every project naming a `database` sits on, and every
/// checkout that says `on_dolt_server`, named as bd's own `dolt.host`, `dolt.port` and `dolt.user` name it.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Dolt {
    pub host: Option<String>,
    pub port: Option<u16>,
    pub user: Option<String>,
}

impl Dolt {
    /// Where `project`'s tracker sits on this server, or nothing for a
    /// project read through its checkout.
    fn server_of(&self, project: &Project) -> anyhow::Result<Option<Server>> {
        let name = &project.name;
        let checked_out = !project.path.as_os_str().is_empty();
        let Some(database) = &project.database else {
            if !checked_out {
                anyhow::bail!("{name} names neither a path nor a database; name one of them");
            }
            if project.user.is_some() {
                anyhow::bail!(
                    "{name} names a user beside its path, and bd takes a checkout's user from \
                     the checkout; remove it, or name a database in place of the path"
                );
            }
            return Ok(None);
        };
        if checked_out {
            anyhow::bail!("{name} names both a path and a database; name one of them");
        }
        if database.is_empty() || database == ".." || database.contains(['/', '\\']) {
            anyhow::bail!("{name}'s database {database:?} is not a database name");
        }
        let Address { host, port } = self.address_for(&format!("{name} names a database"))?;
        let Some(user) = project.user.clone().or_else(|| self.user.clone()) else {
            anyhow::bail!(
                "{name} names a database, but neither it nor [dolt] names a user to read it as"
            );
        };
        Ok(Some(Server {
            host,
            port,
            database: database.clone(),
            user,
        }))
    }

    /// Where bd reaches this server for `project`, or nothing for a project
    /// that is not a checkout said to be on it.
    fn address_of(&self, project: &Project) -> anyhow::Result<Option<Address>> {
        let name = &project.name;
        if !project.on_dolt_server {
            return Ok(None);
        }
        if project.database.is_some() {
            anyhow::bail!(
                "{name} names a database, which is on the [dolt] server already; remove \
                 on_dolt_server"
            );
        }
        self.address_for(&format!("{name} says on_dolt_server"))
            .map(Some)
    }

    /// Where this server listens, or a refusal that opens with what `asked`
    /// for it.
    fn address_for(&self, asked: &str) -> anyhow::Result<Address> {
        let Some(host) = &self.host else {
            anyhow::bail!("{asked}, but [dolt] names no host to find it on");
        };
        let Some(port) = self.port else {
            anyhow::bail!("{asked}, but [dolt] names no port to find it on");
        };
        Ok(Address {
            host: host.clone(),
            port,
        })
    }
}

/// Where a Dolt server listens, as bd is told it with `BEADS_DOLT_SERVER_HOST`
/// and `_PORT`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Address {
    pub host: String,
    pub port: u16,
}

/// Where one tracker sits on a Dolt server, as bd is told it with
/// `BEADS_DOLT_SERVER_HOST`, `_PORT`, `_DATABASE` and `_USER`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Server {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Roots {
    /// The roots named outright, under the project whose tracker holds each.
    /// Bead prefixes are per-tracker and uncoordinated, so an id on its own
    /// names nothing bdi can go and read.
    pub explicit: BTreeMap<String, Vec<String>>,
    /// The beads the command line names, under the project each is in. Each
    /// one's tree is read beside the ones discovery finds, and the view
    /// starts focused on the bead.
    #[serde(skip)]
    pub named_on_the_command_line: BTreeMap<String, Vec<String>>,
}

impl Roots {
    /// The beads the command line names, each under its project.
    pub fn named_beads(&self) -> Vec<BeadKey> {
        self.named_on_the_command_line
            .iter()
            .flat_map(|(project, ids)| {
                ids.iter().map(|id| BeadKey {
                    project: project.clone(),
                    id: id.clone(),
                })
            })
            .collect()
    }
}

/// A badge opens a table, so every key written after `[[projects.badges]]`
/// lands in it. A badge that took a project's `path` would leave the project
/// reporting a key the reader did in fact write as missing.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Badge {
    /// Which value of the bead this badge draws, by the key that names it: a
    /// field of the bead by its own name, and a member of a field's object by
    /// the two joined with a dot.
    pub key: String,
    #[serde(rename = "match")]
    pub match_value: Option<Pattern>,
    /// Fields of the bead, each with a pattern it must match for the badge to
    /// draw, keyed as `key` is. Every one must match.
    ///
    /// A field the bead does not hold reads as empty, so `""` asks for its
    /// absence and `".+"` for its presence. A list matches where any one of
    /// its members does.
    #[serde(default)]
    pub when: BTreeMap<String, Pattern>,
    /// Fields of the bead, each with a pattern, read as `when` reads them.
    /// The badge does not draw where any one matches.
    #[serde(default)]
    pub unless: BTreeMap<String, Pattern>,
    pub render: String,
    /// What the badge says on a row too narrow for its `render`, as a template
    /// over the same captures and fields.
    ///
    /// A template rather than a character, because a badge's length is not
    /// `bdi`'s to choose at either end: a setup that wants a bare glyph writes
    /// one, and one that wants a number keeps the number.
    ///
    /// A brace pair naming nothing the bead supplied leaves the badge with no
    /// short form, as it leaves it with no `link`: a row that fell back to a
    /// half-substituted template would put the template in front of the reader
    /// at exactly the widths where it had least room to explain itself.
    pub short: Option<String>,
    /// Where the badge points, as a template over the same captures and fields
    /// `render` reads.
    ///
    /// A brace pair naming nothing the bead supplied leaves the badge with
    /// no link at all: a destination built out of a part that was never
    /// there points somewhere else.
    pub link: Option<String>,
    /// What the badge is drawn in, for one whose config names a colour. A
    /// badge that names none is drawn in the tone of the row it sits on.
    pub colour: Option<Colour>,
    #[serde(default)]
    pub drawn_on: DrawnOn,
}

/// The rows a badge is drawn on.
///
/// Only an entry knows whether its badge means anything on another bead's
/// row: a blocker's ticket drawn there unasked would read as the row's own.
/// A name rather than a flag, so rows further away can be named later.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DrawnOn {
    /// Its bead's own row alone.
    #[default]
    Own,
    /// Its bead's row, and the row of each bead its bead blocks directly
    /// while that row rests shut and its bead is open.
    Blocked,
}

/// A colour a badge or an open bead's id may be drawn in: a slot of `bdi`'s
/// own palette, or a colour the reader wrote.
///
/// Parsed here and resolved in `view::palette`, so the name a config may write
/// is this module's and the colour behind it is the palette's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colour {
    /// What this bead's status is drawn in, which is what its id is drawn in
    /// as well. The one colour here that varies per bead: a badge naming it is
    /// red on a blocked bead and orange on an in-progress one.
    ///
    /// Apart from `Slot` rather than one of them because it is not one slot.
    /// It is five, chosen per bead, which is `view::draw::tone`'s rule and not
    /// a value the palette holds.
    Status,
    /// One slot of the palette, drawn in whatever that slot is drawn in and
    /// moving with the theme as it does.
    Slot(Slot),
    /// A colour the reader named outright, drawn in exactly that.
    ///
    /// `colours-come-from-the-palette` refuses a colour named under `src/`.
    /// This is not one: it is data a config carried in.
    Absolute(Color),
}

/// Every slot of `bdi`'s own palette a badge may name, and the name a config
/// writes for each.
///
/// The whole palette rather than the slots that look useful on a badge, so a
/// slot added to `palette` belongs here too.
///
/// `voice` is the one treatment `palette` names that is missing here, because
/// it is not a slot: it is a function of the reader's declared background,
/// with no one value to draw a badge in.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Slot {
    /// `bd`'s own colour for each status, as a fixed colour rather than this
    /// bead's.
    StatusOpen,
    StatusInProgress,
    StatusBlocked,
    StatusClosed,
    StatusDeferred,
    /// `bd show`'s colour for the id at the head of the page.
    Identity,
    /// A live agent is here.
    Agent,
    /// This wants looking at.
    Attention,
    /// The three rungs of how live a row is, as fixed treatments rather than
    /// this row's.
    TierStaffed,
    TierOpen,
    TierFinished,
    /// How the tree is shaped rather than how a bead is going.
    Structure,
    /// Metadata, chrome, an affordance, a rule.
    Quiet,
    /// Every row of the bead window.
    Page,
    /// `bdi`'s own sentence about a forest where nothing went wrong in it.
    Plain,
    /// A code span or a code block: prose's own namespace.
    Code,
    /// The row under the cursor.
    Selected,
    /// A window's own name, on its border.
    Title,
    /// `bd show`'s section names.
    Section,
    /// A heading in prose.
    Heading,
    /// Prose's own emphasis.
    Emphasis,
    Strong,
    /// Somewhere to go.
    Link,
}

/// A slot first, then a colour, and the name the reader wrote in the refusal.
///
/// A slot first because the two name sets are `bdi`'s and the terminal's and
/// nothing coordinates them: were a slot name ever to become a colour name as
/// well, a config that meant the slot would quietly start drawing the colour.
///
/// The refusal says what was written rather than what was expected, because
/// what was expected is two dozen slots and every form `Color` reads — more
/// than the line at the foot of the screen can hold.
impl<'de> Deserialize<'de> for Colour {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::IntoDeserializer;

        let written = String::deserialize(deserializer)?;
        if written == STATUS {
            return Ok(Colour::Status);
        }
        let slot: Result<Slot, serde::de::value::Error> =
            Slot::deserialize(written.as_str().into_deserializer());
        if let Ok(slot) = slot {
            return Ok(Colour::Slot(slot));
        }
        crate::view::palette::colour_named(&written)
            .map(Colour::Absolute)
            .ok_or_else(|| {
                serde::de::Error::custom(format!(
                    "{written:?} is neither a slot of bdi's palette nor a colour"
                ))
            })
    }
}

/// Written back as the reader wrote it, because `--snapshot-json` is read by
/// someone holding the config beside it.
impl Serialize for Colour {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Colour::Status => serializer.serialize_str(STATUS),
            Colour::Slot(slot) => slot.serialize(serializer),
            // `Color`'s own `Display`, which is what its `FromStr` reads, so
            // what comes out of here goes back in.
            Colour::Absolute(colour) => serializer.collect_str(colour),
        }
    }
}

/// The one colour that is neither a slot nor a value, so the one whose name
/// neither `Slot` nor `Color` carries.
const STATUS: &str = "status";

/// A badge's `match`: the pattern a setup wrote, and that pattern compiled.
///
/// Anchored against the whole value. `match` was an exact-value test before
/// it was a pattern, and anchoring is what keeps every config written then
/// saying what it said: unanchored, `human` would begin drawing on
/// `inhumane`.
///
/// Compiled here, as the config is read, because badges are applied to every
/// bead of every collection.
#[derive(Debug, Clone)]
pub struct Pattern {
    source: String,
    anchored: Regex,
}

impl Pattern {
    pub fn new(source: &str) -> Result<Self, regex_lite::Error> {
        Ok(Self {
            source: source.to_string(),
            anchored: Regex::new(&format!("^(?:{source})$"))?,
        })
    }

    fn captures<'v>(&self, value: &'v str) -> Option<Captures<'v>> {
        self.anchored.captures(value)
    }

    /// Whether any of `members` matches, where none reads as one empty value.
    fn matches_any(&self, members: &[Cow<'_, str>]) -> bool {
        match members {
            [] => self.anchored.is_match(""),
            _ => members.iter().any(|member| self.anchored.is_match(member)),
        }
    }
}

/// The compiled pattern is a function of the source text, so the source text
/// is the whole of what two patterns can differ by. Written out because no
/// regex implements `PartialEq`, and this equality is load-bearing: it is how
/// a re-read config is judged against the one in force.
impl PartialEq for Pattern {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
    }
}

impl Eq for Pattern {}

impl<'de> Deserialize<'de> for Pattern {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let source = String::deserialize(deserializer)?;
        Pattern::new(&source)
            .map_err(|e| serde::de::Error::custom(format!("{source:?} is no pattern: {e}")))
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Anomalies {
    pub stale_claim_days: i64,
    /// The beads some agent should be watching: those any one of these
    /// selects. A setup names them, because which beads wait on someone is
    /// how its agents are organised. None by default.
    pub unwatched: Vec<Select>,
}

impl Anomalies {
    /// Whether some agent should be watching `bead`, which `project`'s
    /// tracker holds.
    pub fn wants_watched(&self, project: &str, bead: &Bead) -> bool {
        self.unwatched
            .iter()
            .any(|select| select.selects(project, bead))
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Join {
    pub pane_key: String,
    pub agent_session_key: String,
}

/// How a setup marks the beads that deliver work through a pull request.
/// Neither is bd's, so neither has a default.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Delivery {
    /// The metadata key that marks a `gh:pr` gate as some other effort's
    /// pull request, where it holds `true`.
    pub outside_key: Option<String>,
    /// The label that marks a molecule's outcome step.
    pub outcome_label: Option<String>,
}

/// Where a setup keeps a bead's A2UI surface. A2UI is not bd's, so the key
/// has no default.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct A2ui {
    /// The metadata key holding a bead's A2UI surface, which `bdi bd` may
    /// set or clear.
    pub surface_key: Option<String>,
}

/// Where `bdi` watches for something saying a project's work has moved on.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Changes {
    /// The socket to watch, rather than the one under the directory this
    /// login session owns.
    ///
    /// Told rather than derived because the two parties that have to agree on
    /// it can be in different login sessions: `bdi` is a TUI a human runs and
    /// a producer is a daemon, and a runtime directory scopes to exactly the
    /// session. Derived, each is free to be right about a different path;
    /// named here, it is one fact both are given. A machine that owns no
    /// runtime directory at all — macOS — has nothing to derive and gets its
    /// channel from this key or not at all.
    ///
    /// The socket is created `0600` wherever it goes, and both platforms
    /// `bdi` runs on check that mode when something connects, so the channel
    /// is this user's for the same reason on either. Who may replace the
    /// socket is the directories above it to say, so `bdi` reads the way down
    /// to it as well: where a directory on that way is one somebody else may
    /// take a name in, `bdi` names that directory and polls.
    ///
    /// Per user, so it cannot be what two simultaneous `bdi` runs differ by —
    /// both read this file and derive this path. `--socket` is what one of
    /// them overrides it with.
    pub socket: Option<PathBuf>,
    /// How long a project that does not poll is taken to be current after
    /// its last read, or after the last word from something covering it.
    /// Past that, nothing vouches for its rows and the screen says so.
    ///
    /// The default is three of the 20-second heartbeats a producer reading a
    /// Dolt event stream renews from, so one or two late heartbeats do not
    /// read as a producer that has gone.
    pub covered_for_seconds: u64,
}

impl Default for Changes {
    fn default() -> Self {
        Self {
            socket: None,
            covered_for_seconds: 60,
        }
    }
}

impl Changes {
    pub fn covered_for(&self) -> Duration {
        Duration::from_secs(self.covered_for_seconds)
    }
}

/// How `bdi web` writes, where it is started taking writes.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Web {
    /// The actor bd records every write from the page under, whoever reached
    /// it. Without one a write would carry whatever actor the serving
    /// process's own environment gives bd.
    pub actor: Option<String>,
}

impl Web {
    /// The actor a writable `bdi web` writes as, or why it cannot start.
    pub fn actor(&self) -> anyhow::Result<&str> {
        match self.actor.as_deref().map(str::trim) {
            Some(actor) if actor.contains('\0') => {
                anyhow::bail!("[web] actor holds a NUL byte, which no command line can pass to bd")
            }
            Some(actor) if !actor.is_empty() => Ok(actor),
            _ => anyhow::bail!(
                "bdi web --writes needs [web] actor in the config: the one actor bd \
                 records every write from the page under"
            ),
        }
    }
}

/// Where `bdi watch` takes its socket.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Watcher {
    /// The socket to watch, rather than the one under the directory this
    /// login session owns. A path of its own, apart from `[changes]`, so a
    /// view never holds the watcher's socket. Checked as `[changes]`'s is.
    pub socket: Option<PathBuf>,
}

/// Which gates `bdi gates` settles, and how often it looks.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Gates {
    /// How long `bdi gates` waits after one look at the gates before the
    /// next.
    pub poll_seconds: u64,
    /// The repository owners whose gates this `bdi gates` settles,
    /// in any case. Empty settles every owner's. Two instances signed in to
    /// GitHub as different accounts each name their own owners, and each
    /// leaves the other's gates alone.
    pub owners: Vec<String>,
    /// The repository owners whose gates this `bdi gates` leaves to
    /// another, in any case, whatever `owners` says. One instance can settle
    /// every owner's but those a second instance names in its `owners`.
    pub excluded_owners: Vec<String>,
}

impl Default for Gates {
    fn default() -> Self {
        Self {
            poll_seconds: 60,
            owners: Vec::new(),
            excluded_owners: Vec::new(),
        }
    }
}

impl Gates {
    pub fn poll(&self) -> Duration {
        Duration::from_secs(self.poll_seconds)
    }

    /// Whether this `bdi gates` settles the pull requests `owner` holds. A
    /// repository whose owner cannot be read is settled only where `owners`
    /// is empty, since no owner it might have is left out.
    pub fn settles(&self, owner: Option<&str>) -> bool {
        let named = |owners: &[String], owner: &str| {
            owners.iter().any(|named| named.eq_ignore_ascii_case(owner))
        };
        match owner {
            Some(owner) => {
                (self.owners.is_empty() || named(&self.owners, owner))
                    && !named(&self.excluded_owners, owner)
            }
            None => self.owners.is_empty(),
        }
    }
}

/// How `bdi` runs each `bd` it reads a tracker with, and which metadata
/// `bdi bd` may write with it.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Bd {
    /// How long one `bd` call is waited for before it is stopped and its
    /// tracker reads as not answering. A dial of the tracker's server that
    /// fails is tried again inside this time.
    ///
    /// Configured because what a healthy call costs follows the load on the
    /// server, and a tracker whose calls always take longer than this is
    /// never read. Under a load of 53 to 79 the slowest calls measured took
    /// about 42s.
    pub deadline_seconds: u64,
    /// The metadata keys `bdi bd` may set or clear beside the one
    /// `[a2ui] surface_key` names. `bdi` gives them no meaning.
    pub writable_metadata: Vec<String>,
}

impl Default for Bd {
    fn default() -> Self {
        Self {
            deadline_seconds: 60,
            writable_metadata: Vec::new(),
        }
    }
}

impl Bd {
    /// Saturating at a century rather than refusing, because every value
    /// past it says the same thing, a call no run sees stopped, and past
    /// some of them the clock cannot say when the deadline falls.
    pub fn deadline(&self) -> Duration {
        Duration::from_secs(self.deadline_seconds).min(A_CENTURY)
    }
}

const A_CENTURY: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Tui {
    /// How long a project waits after one read before it asks for the next,
    /// where it polls at all. A collection is several `bd` subprocesses
    /// against each tracker's server, per instance running, so this is
    /// measured in seconds.
    ///
    /// A gap after a read rather than a period a read happens inside, and the
    /// difference is worth reading twice: the next ask is armed by the read
    /// that came back, so the effective period is this plus however long a
    /// read takes — `bdi-rer.4` measured 1.53s for the cascade. What it buys
    /// is that each project's schedule comes from its own history and nothing
    /// else, so projects drift apart rather than all paying the cascade on
    /// one tick, and a slow project delays only itself.
    ///
    /// Measured at `40f4eb5` against Dolt-backed trackers, one of 129 beads
    /// and one larger: 1.1 to 1.5 seconds for the small one alone, 2.3 to
    /// 2.4 for the larger alone, 3.5 to 4.1 for both together.
    ///
    /// Most of that is fixed per project rather than per row — a project
    /// costs seven-plus processes before its rows are read at all — so the
    /// cost follows the number of projects configured as much as the size of
    /// any one tracker, and a config naming twice as many wants a longer
    /// interval than this one.
    ///
    /// Setting it below a collection is allowed and is bounded, because the
    /// gap does not start until the read ends: a project asks again this long
    /// after its last answer, never sooner and never twice over. So a short
    /// interval buys back-to-back collections with no idle gap, and a view as
    /// fresh as the collection allows rather than as the interval promised.
    pub refresh_seconds: u64,

    /// How long a collection may go unanswered before `bdi` reports the
    /// tracker as having stopped answering rather than as being read.
    ///
    /// A collection is several `bd` calls one after another, and reports
    /// nothing until it is done, so without this a tracker whose calls each
    /// run up to `[bd] deadline_seconds` is drawn exactly as one asked half a
    /// second ago.
    ///
    /// Configured rather than fixed for the same reason the interval above is,
    /// and by the same measurement: what a healthy collection costs follows
    /// the number of projects, so a config naming twice as many waits longer
    /// before anything is wrong. The default is around eight times the 3.5 to
    /// 4.1 seconds measured for the two projects that measurement was taken
    /// on.
    ///
    /// Passing it abandons nothing. The collection runs on, and a tracker that
    /// answers at last puts its rows up. Each `bd` in it is stopped only at
    /// `[bd] deadline_seconds`.
    pub unanswered_after_seconds: u64,

    /// How long the tail waits after herdr answers before it asks for the
    /// selected pane again. The one interval here counted in milliseconds,
    /// because it is the one that is under a second: the tail is a live
    /// view of a pane, and seconds cannot say how live.
    ///
    /// A gap after an answer rather than a period, as `refresh_seconds` is:
    /// a slow herdr stretches the gap rather than piling asks up behind
    /// itself. The read is one `herdr` process, measured at 2–5 ms, so at
    /// the default four a second cost about a hundredth of a core while the
    /// pane is changing, and a pane that is not is waited on — and four
    /// a second is where a reader stops being able to tell the band from the
    /// pane it is reading.
    pub tail_refresh_millis: u64,

    /// How long the view keeps what one herdr session last listed of its
    /// agents before it asks that session again, and nothing where it is to
    /// ask at every collection.
    ///
    /// Each ask starts a `herdr` process, and a view of many projects
    /// collects about once a second, so asking every time is most of what a
    /// quiet view costs.
    pub agent_refresh_seconds: u64,

    /// How far one notch of the wheel moves the forest, and the bead window
    /// over it.
    ///
    /// Settled here rather than in code because no one number serves every
    /// device: a wheel reports a detent, and a high-precision trackpad
    /// reports once per cell of travel, so the same value is a nudge on one
    /// and a leap on the other.
    ///
    /// The terminal's own knob cannot reach this. A terminal scaling the
    /// wheel for its scrollback neutralises that scaling to its sign while a
    /// program is reading mouse reports, so what arrives here is one report
    /// per detent whatever the reader set.
    pub wheel_notch_lines: usize,
}

/// What the reader's terminal is, in the one respect `bdi` can neither see
/// nor ask.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub background: Background,
}

/// The background the reader's terminal draws on.
///
/// The reader says it because `bdi` cannot find it out. A terminal query
/// degrades either to a wait or to a confident wrong answer, and a wrong
/// answer of that kind is intermittent — right in one terminal and wrong in
/// another, right outside a multiplexer and wrong inside it — so nobody can
/// see what is producing it. A declaration is wrong the same way on every
/// terminal from the first frame, which is what makes it something the
/// reader notices and one line fixes.
///
/// Their background rather than their theme, and that is the whole axis
/// rather than a stand-in for a richer one. A theme brings its own
/// foreground and its own colour 8, so `bdi` needs neither; what no theme
/// can tell it is which side of the background a treatment of `bdi`'s own
/// will land on.
///
/// Dark is what an undeclared reader gets, because it is what the shipped
/// tones were chosen against: the default changes nothing for anyone
/// already reading `bdi`.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Background {
    #[default]
    Dark,
    Light,
}

/// How the tail reads a pane, by the agent in it.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Tail {
    /// The crop for each agent, keyed by the name the agent provider gives
    /// it. A pane whose agent has none is tailed as it stands.
    pub crop: BTreeMap<String, Crop>,
}

impl Tail {
    pub fn crop_for(&self, agent: &str) -> Option<Crop> {
        self.crop.get(agent).copied()
    }
}

/// Where on a pane's screen the tail cuts, by the name a config gives it.
///
/// Each strategy knows one agent's layout, so the model knows none.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Crop {
    /// Above Claude Code's input box: the top of the two full-width rules
    /// that hold it, counted up from the bottom of the screen.
    ClaudeCode,
}

impl Default for Anomalies {
    fn default() -> Self {
        Self {
            stale_claim_days: 30,
            unwatched: Vec::new(),
        }
    }
}

impl Default for Join {
    fn default() -> Self {
        Self {
            pane_key: "agent_pane".to_string(),
            agent_session_key: "agent_session".to_string(),
        }
    }
}

impl Default for Tui {
    fn default() -> Self {
        Self {
            refresh_seconds: 30,
            unanswered_after_seconds: 30,
            tail_refresh_millis: 250,
            agent_refresh_seconds: 10,
            wheel_notch_lines: 3,
        }
    }
}

impl Tui {
    pub fn refresh(&self) -> Duration {
        Duration::from_secs(self.refresh_seconds)
    }

    pub fn tail_refresh(&self) -> Duration {
        Duration::from_millis(self.tail_refresh_millis)
    }

    /// The same, as the clock arithmetic beside a project's name counts in,
    /// or the longest interval there is where the config named a patience
    /// longer than that.
    ///
    /// Saturating rather than refusing, because every value up there says the
    /// same thing — a collection this patience gives up on is one no run
    /// reaches — and because the patience is only ever compared against, so
    /// the longest interval there is is an answer every reader of it holds.
    /// `TimeDelta` runs out twice on the way: at `i64` seconds, and again
    /// three decimal places short of that, so a patience past the second
    /// limit is a thousandth of the way to the first.
    pub fn unanswered_after(&self) -> TimeDelta {
        seconds_or_the_longest(self.unanswered_after_seconds)
    }

    /// Saturating for the reason the patience is: a listing kept that long is
    /// one no run outlives.
    pub fn agent_refresh(&self) -> TimeDelta {
        seconds_or_the_longest(self.agent_refresh_seconds)
    }
}

fn seconds_or_the_longest(seconds: u64) -> TimeDelta {
    i64::try_from(seconds)
        .ok()
        .and_then(TimeDelta::try_seconds)
        .unwrap_or(TimeDelta::MAX)
}

impl Config {
    /// A config naming these projects and nothing else, with every other
    /// setting at its default: what discovery builds where no file says more.
    pub fn naming(projects: Vec<Project>) -> Self {
        Config {
            projects,
            roots: Roots::default(),
            badges: Vec::new(),
            views: Vec::new(),
            anomalies: Anomalies::default(),
            join: Join::default(),
            delivery: Delivery::default(),
            a2ui: A2ui::default(),
            changes: Changes::default(),
            watcher: Watcher::default(),
            gates: Gates::default(),
            web: Web::default(),
            bd: Bd::default(),
            tui: Tui::default(),
            theme: Theme::default(),
            tail: Tail::default(),
            row: Layout::default(),
            dolt: Dolt::default(),
            hc: None,
            scope: Scope::default(),
            named_without_git: false,
        }
    }

    /// Every metadata key `bdi bd` may set or clear.
    pub fn writable_metadata(&self) -> Vec<&str> {
        self.a2ui
            .surface_key
            .iter()
            .chain(&self.bd.writable_metadata)
            .map(String::as_str)
            .collect()
    }

    /// The badges this project draws: the global list, with a project's own
    /// entries for a key ahead of the global entries for that same key.
    ///
    /// A project wins a value by being tried first rather than by replacing
    /// anything, so a value its own entries do not read falls through to the
    /// shared shapes. Its entries stand where the global list's first entry for
    /// that key stood, so naming a key does not reorder the row. Keys only the
    /// project names follow the rest.
    pub fn badges_for_project(&self, project: &str) -> Vec<Badge> {
        let Some(own) = self
            .projects
            .iter()
            .find(|p| p.name == project)
            .map(|p| p.badges.as_slice())
            .filter(|own| !own.is_empty())
        else {
            return self.badges.clone();
        };
        let mut drawn: Vec<Badge> = Vec::new();
        let mut went_ahead_of: BTreeSet<&str> = BTreeSet::new();
        for global in &self.badges {
            if own.iter().any(|b| b.key == global.key) && went_ahead_of.insert(&global.key) {
                drawn.extend(own.iter().filter(|b| b.key == global.key).cloned());
            }
            drawn.push(global.clone());
        }
        drawn.extend(
            own.iter()
                .filter(|b| !went_ahead_of.contains(b.key.as_str()))
                .cloned(),
        );
        drawn
    }

    /// The names of the views listing `bead`, which `project`'s tracker
    /// holds, in the order the config names them.
    pub fn views_holding(&self, project: &str, bead: &Bead) -> Vec<String> {
        self.views
            .iter()
            .filter(|view| view.holds(project, bead))
            .map(|view| view.name.clone())
            .collect()
    }

    fn refuse_views_that_cannot_list(&self) -> anyhow::Result<()> {
        let mut seen = BTreeSet::new();
        let repeated: BTreeSet<&str> = self
            .views
            .iter()
            .map(|view| view.name.as_str())
            .filter(|name| !seen.insert(*name))
            .collect();
        if !repeated.is_empty() {
            anyhow::bail!(
                "each view needs a name of its own, and these are used more than once: {}",
                repeated.into_iter().collect::<Vec<_>>().join(", ")
            );
        }
        for view in &self.views {
            if view.select.is_empty() {
                anyhow::bail!(
                    "the view {} has no [[views.select]], so it would list nothing; give it one",
                    view.name
                );
            }
            if let Some(unknown) = view
                .select
                .iter()
                .flat_map(|select| &select.projects)
                .find(|named| !self.is_configured(named))
            {
                anyhow::bail!(
                    "the view {} selects from {unknown}, but there is no project called \
                     {unknown}; the configured projects are {}",
                    view.name,
                    names_of(&self.projects).join(", ")
                );
            }
        }
        Ok(())
    }

    /// The projects this run reads whose names git did not give.
    ///
    /// One call for both mouths: the snapshot the screen draws and the
    /// snapshot `--json` prints are built from this, so neither can qualify
    /// a name the other does not.
    pub fn projects_named_without_git(&self) -> Vec<String> {
        match self.named_without_git {
            true => self.read().map(|project| project.name.clone()).collect(),
            false => Vec::new(),
        }
    }

    /// The repository a gate in `project`'s tracker waits in where it names
    /// none, where the project has one.
    pub fn repo_of(&self, project: &str) -> Option<&str> {
        self.projects
            .iter()
            .find(|p| p.name == project)
            .and_then(|p| p.repo.as_deref())
    }

    pub fn from_toml(s: &str) -> anyhow::Result<Self> {
        let table: toml::Table = toml::from_str(s)?;
        if table
            .get("roots")
            .and_then(|roots| roots.get("metadata_keys"))
            .is_some()
        {
            anyhow::bail!(
                "[roots] metadata_keys is no longer used, because every unfinished bead is \
                 now a root; remove it"
            );
        }
        let mut cfg: Config = table.try_into()?;
        for project in &mut cfg.projects {
            project.server = cfg.dolt.server_of(project)?;
            project.address = cfg.dolt.address_of(project)?;
            project.poll = project.poll.beside(project.serve);
            if let Some(repo) = &project.repo {
                if !names_a_repository(repo) {
                    anyhow::bail!(
                        "{}'s repo {repo:?} is not a repository; write it as OWNER/REPO or \
                         HOST/OWNER/REPO",
                        project.name
                    );
                }
            }
        }
        if cfg.projects.is_empty() {
            anyhow::bail!("config names no projects; bdi has nothing to read");
        }
        if cfg.bd.deadline_seconds == 0 {
            anyhow::bail!(
                "[bd] deadline_seconds is 0, which stops every bd as it starts; give it at least 1"
            );
        }
        let repeated = cfg.names_borne_by_more_than_one_project();
        if !repeated.is_empty() {
            anyhow::bail!(
                "each project needs a name of its own, and these are used more than once: {}",
                repeated.join(", ")
            );
        }
        if let Some(project) = cfg.projects.iter().find(|p| {
            p.environment_command
                .as_ref()
                .is_some_and(Command::names_no_program)
        }) {
            anyhow::bail!(
                "{}'s environment_command is empty; name a program, or remove the setting",
                project.name
            );
        }
        for (named, ids) in &cfg.roots.explicit {
            if !cfg.is_configured(named) {
                anyhow::bail!(
                    "[roots.explicit] lists {} under {named}, but there is no project called \
                     {named}; the configured projects are {}",
                    ids.join(", "),
                    names_of(&cfg.projects).join(", ")
                );
            }
        }
        cfg.refuse_views_that_cannot_list()?;
        if let Some(unknown) = cfg
            .anomalies
            .unwatched
            .iter()
            .flat_map(|select| &select.projects)
            .find(|named| !cfg.is_configured(named))
        {
            anyhow::bail!(
                "[[anomalies.unwatched]] selects from {unknown}, but there is no project called \
                 {unknown}; the configured projects are {}",
                names_of(&cfg.projects).join(", ")
            );
        }
        let mut named: HashSet<&Cell> = HashSet::new();
        if let Some(twice) = cfg.row.cells().find(|cell| !named.insert(cell)) {
            anyhow::bail!("[row] names {twice} twice; name it in only one list");
        }
        let configured: BTreeSet<String> = cfg
            .projects
            .iter()
            .flat_map(|project| cfg.badges_for_project(&project.name))
            .map(|badge| badge.key)
            .collect();
        if let Some(unconfigured) = cfg
            .row
            .cells()
            .find(|cell| matches!(cell, Cell::Badge(key) if !configured.contains(key)))
        {
            anyhow::bail!(
                "[row] names {unconfigured}, but no [[badges]] or [[projects.badges]] entry \
                 defines it"
            );
        }
        Ok(cfg)
    }

    /// The config with each project on a server read in the directory kept
    /// for its database under `kept_in`. bd finds a tracker only from a
    /// directory holding a `.beads`, so a project with no checkout is read
    /// from one `bdi` makes.
    pub fn keeping_trackers_in(mut self, kept_in: Option<&Path>) -> anyhow::Result<Self> {
        for project in &mut self.projects {
            let Some(server) = &project.server else {
                continue;
            };
            let Some(kept_in) = kept_in else {
                anyhow::bail!(
                    "{} is read from a directory under $HOME, and this session has no $HOME",
                    project.name
                );
            };
            project.path = kept_in.join(&server.database);
        }
        Ok(self)
    }

    /// The projects this run reads, in the order the config names them.
    ///
    /// Every site that gathers reads through this — the collection loop, the
    /// order the trees are drawn in, the forest drawn before any tracker has
    /// answered, the working trees git is asked for — so a project outside
    /// the scope is one nothing can go and read: the projects left out are
    /// not gathered, rather than gathered and hidden. `projects` itself stays
    /// whole for the sites that place a pane.
    pub fn read(&self) -> impl Iterator<Item = &Project> {
        self.projects.iter().filter(|p| self.reads(&p.name))
    }

    pub fn reads(&self, name: &str) -> bool {
        self.scope.reads(name)
    }

    /// The config scoped to the projects `--project` named, or left whole
    /// where none is. What decides that is whether a scope was asked for,
    /// never how many projects one selected: a scope that selected nothing is
    /// refused below rather than obeyed.
    ///
    /// Applied before the roots the command line names, so a *positional*
    /// under a project the scope left out is refused: one command line asking
    /// for a project's root and asking not to read that project contradicts
    /// itself, and the other order would accept it and then draw nothing.
    /// `roots.explicit` is read only inside a project's own collection, so a
    /// root under a project no collection reaches is never consulted.
    ///
    /// A root the *config file* names under an excluded project is not that
    /// contradiction and is left alone — see the test below.
    pub fn scoped_to(mut self, names: &[String]) -> anyhow::Result<Self> {
        if names.is_empty() {
            return Ok(self);
        }
        let unknown: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|named| !self.is_configured(named))
            .collect();
        if !unknown.is_empty() {
            anyhow::bail!(
                "--project names {}, which is not a configured project; the configured \
                 projects are {}",
                unknown.join(", "),
                names_of(&self.projects).join(", ")
            );
        }
        self.scope = Scope::Asked(names.to_vec());
        Ok(self)
    }

    /// The config scoped to the project holding `path` — the directory `bdi`
    /// was started in — or left whole where no project holds it. The
    /// deepest project wins, as it does when the join places a pane.
    pub fn scoped_to_the_project_holding(self, path: &Path) -> Self {
        self.scoped_to_the_project_holding_any_of(&[path.to_path_buf()])
    }

    /// The same, over the places one directory is: its counterpart in each
    /// working tree of the repository it sits in.
    pub fn scoped_to_the_project_holding_any_of(mut self, places: &[PathBuf]) -> Self {
        let holding = places
            .iter()
            .flat_map(|place| {
                self.projects
                    .iter()
                    .filter_map(move |p| Some((p.holds(place)?, p)))
            })
            .max_by_key(|(depth, _)| *depth)
            .map(|(_, project)| project.name.clone());
        if let Some(project) = holding {
            self.scope = Scope::Directory {
                project,
                widened: Vec::new(),
            };
        }
        self
    }

    /// Beads named on the command line, which the view starts focused on.
    /// `<project>:<bead-id>` says whose tracker holds the bead; a
    /// bare id can only mean the one project being read, so the terse form
    /// survives exactly as far as it is unambiguous.
    pub fn with_roots_named_on_the_command_line(
        mut self,
        beads: &[String],
    ) -> anyhow::Result<Self> {
        for named in beads {
            let (project, id) = self.placed(named)?;
            self.roots
                .named_on_the_command_line
                .entry(project)
                .or_default()
                .push(id);
        }
        Ok(self)
    }

    /// The project and bead a command-line root names, or why it names
    /// neither.
    ///
    /// A root under a project the scope left out is a contradiction only
    /// when the reader typed the scope. A scope the directory chose is
    /// widened to take the project in: `bdi meadow:mdw-1` from another
    /// project's desktop reads both.
    fn placed(&mut self, named: &str) -> anyhow::Result<(String, String)> {
        let (project, id) = self.placed_without_widening(named)?;
        if !self.reads(&project) && !self.scope.widen_to(&project) {
            return Err(self.not_reading(named, &project));
        }
        Ok((project, id))
    }

    /// The bead `named` names, written as a command-line root is, in a
    /// project the run reads. Unlike a root, it never widens what is read.
    pub fn bead_read(&self, named: &str) -> anyhow::Result<BeadKey> {
        let (project, id) = self.placed_without_widening(named)?;
        if !self.reads(&project) {
            return Err(self.not_reading(named, &project));
        }
        Ok(BeadKey { project, id })
    }

    /// The project and bead `named` names, in a configured project that the
    /// run may or may not read.
    fn placed_without_widening(&self, named: &str) -> anyhow::Result<(String, String)> {
        let Some((project, id)) = named.split_once(':') else {
            let reading: Vec<&Project> = self.read().collect();
            return match reading.as_slice() {
                [only] => Ok((only.name.clone(), named.to_string())),
                several => anyhow::bail!(
                    "{named} does not say which project it is in, and bdi is reading {}; \
                     write it as <project>:{named}",
                    several
                        .iter()
                        .map(|p| p.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            };
        };
        if project.is_empty() || id.is_empty() {
            anyhow::bail!("{named} is not <project>:<bead-id>");
        }
        if !self.is_configured(project) {
            anyhow::bail!(
                "{named}: {project} is not a configured project; the configured \
                 projects are {}",
                names_of(&self.projects).join(", ")
            );
        }
        Ok((project.to_string(), id.to_string()))
    }

    fn not_reading(&self, named: &str, project: &str) -> anyhow::Error {
        anyhow::anyhow!(
            "{named}: bdi is not reading {project}; it is reading {}",
            self.read()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    }

    fn is_configured(&self, name: &str) -> bool {
        self.projects.iter().any(|p| p.name == name)
    }

    fn names_borne_by_more_than_one_project(&self) -> Vec<&str> {
        let mut seen = BTreeSet::new();
        let mut repeated = BTreeSet::new();
        for name in self.projects.iter().map(|p| p.name.as_str()) {
            if !seen.insert(name) {
                repeated.insert(name);
            }
        }
        repeated.into_iter().collect()
    }
}

fn names_of(projects: &[Project]) -> Vec<&str> {
    projects.iter().map(|p| p.name.as_str()).collect()
}

/// Whether `repo` is a repository as a gate names one, with nothing left
/// out of it.
fn names_a_repository(repo: &str) -> bool {
    crate::model::gate::repository(repo).is_some_and(|named| {
        named.host != Some("") && !named.owner.is_empty() && !named.name.is_empty()
    })
}

/// One set of conditions a bead can meet to be chosen, by a view or by an
/// anomaly rule.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Select {
    /// The projects whose beads this selects. Every project where it names
    /// none.
    #[serde(default)]
    pub projects: Vec<String>,
    /// Read as a badge's `when` is read.
    #[serde(default)]
    pub when: BTreeMap<String, Pattern>,
    /// Read as a badge's `unless` is read.
    #[serde(default)]
    pub unless: BTreeMap<String, Pattern>,
}

impl Select {
    /// Whether this selects `bead`, which `project`'s tracker holds.
    pub fn selects(&self, project: &str, bead: &Bead) -> bool {
        (self.projects.is_empty() || self.projects.iter().any(|p| p == project))
            && conditions_hold(&self.when, &self.unless, bead)
    }
}

/// Whether every one of `when` matches `bead` and none of `unless` does.
fn conditions_hold(
    when: &BTreeMap<String, Pattern>,
    unless: &BTreeMap<String, Pattern>,
    bead: &Bead,
) -> bool {
    let matched = |(field, pattern): (&String, &Pattern)| pattern.matches_any(&bead.members(field));
    when.iter().all(matched) && !unless.iter().any(matched)
}

impl Badge {
    /// Whether this badge's `when` and `unless` let it draw on `bead`.
    pub fn draws_on(&self, bead: &Bead) -> bool {
        conditions_hold(&self.when, &self.unless, bead)
    }

    /// Render this badge for the value of its key on `bead`, or `None` if it
    /// does not apply. `{}` in `render` is replaced by the whole value, and
    /// `{name}` by what the pattern's capture of that name took, or else by
    /// the bead's value under the key `name`. A brace pair naming neither is
    /// left as it was written, and the pair taken is the innermost, so `{{}}`
    /// still draws braces around the value.
    ///
    /// One pass, so what is placed is never read again: a value spelled like
    /// a placeholder is a value.
    pub fn apply(&self, value: &str, bead: &Bead) -> Option<String> {
        Some(self.fill(&self.render, value, bead)?.text)
    }

    /// What this badge says where the row cannot afford its `render`: its
    /// `short` filled in from the captures `render` reads, or `None` where the
    /// config names no short form, the badge does not apply, or a brace pair
    /// in the template named nothing the value or the bead supplied.
    pub fn short_for(&self, value: &str, bead: &Bead) -> Option<String> {
        let filled = self.fill(self.short.as_ref()?, value, bead)?;
        filled.whole.then_some(filled.text)
    }

    /// Where this badge points for a value: its `link` filled in from the
    /// captures and fields `render` reads, or `None` where the config names no
    /// link, the badge does not apply, or a brace pair in the template named
    /// nothing the value or the bead supplied.
    pub fn link_for(&self, value: &str, bead: &Bead) -> Option<String> {
        let filled = self.fill(self.link.as_ref()?, value, bead)?;
        filled.whole.then_some(filled.text)
    }

    /// `template` filled in for `value`, or `None` where this badge does not
    /// apply to the value at all.
    fn fill(&self, template: &str, value: &str, bead: &Bead) -> Option<Filled> {
        let taken = match &self.match_value {
            Some(pattern) => Some(pattern.captures(value)?),
            None => None,
        };

        let mut text = String::new();
        let mut whole = true;
        let mut rest = template;
        while let Some(close) = rest.find('}') {
            let Some(open) = rest[..close].rfind('{') else {
                text.push_str(&rest[..=close]);
                rest = &rest[close + 1..];
                continue;
            };
            let name = &rest[open + 1..close];
            let placed = match name {
                "" => Some(Cow::Borrowed(value)),
                _ => taken
                    .as_ref()
                    .and_then(|taken| taken.name(name))
                    .map(|capture| Cow::Borrowed(capture.as_str()))
                    .or_else(|| bead.value(name)),
            };
            whole &= placed.is_some();
            text.push_str(&rest[..open]);
            text.push_str(placed.as_deref().unwrap_or(&rest[open..=close]));
            rest = &rest[close + 1..];
        }
        text.push_str(rest);
        Some(Filled { text, whole })
    }
}

/// One template filled in for one value.
struct Filled {
    text: String,
    /// Whether every brace pair in the template named something the value
    /// supplied. `render` draws a pair that named nothing as it was written,
    /// and a `link` carrying one is dropped, so the two need telling apart.
    whole: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::row::{Cell, Layout};
    use std::path::Path;

    const EVERY_SECTION: &str = r#"
[[projects]]
name = "arkham"
path = "/home/user/arkham"
credential_command = "secret-tool lookup tracker arkham"

[[projects]]
name = "kadath"
path = "/home/user/dev/kadath"
credential_command = "cat /home/user/dev/kadath/.beads-password"
prefix = "kad"
events_journal = true
serve = "127.0.0.1:8742"
repo = "kadath/kadath"

[[projects.badges]]
key    = "metadata.delivery_pr"
render = "⇢ kadath/{}"

[roots.explicit]
arkham  = ["a-1", "a-9"]
kadath = ["b-1"]

[[badges]]
key    = "metadata.delivery_pr"
render = "⇢ {}"

[[badges]]
key    = "metadata.blocked_on"
match  = "human"
render = "⏸ waiting"

[anomalies]
stale_claim_days = 7

[join]
pane_key = "herdr_pane"
agent_session_key = "seat_session"

[a2ui]
surface_key = "layout"

[changes]
socket = "/var/folders/T/beady-eye/changes.sock"
covered_for_seconds = 90

[watcher]
socket = "/var/folders/T/beady-eye/watcher.sock"

[gates]
poll_seconds = 300
owners = ["example", "miskatonic"]
excluded_owners = ["dunwich"]

[web]
actor = "carter"

[bd]
deadline_seconds = 45
writable_metadata = ["berth", "tide_note"]

[tui]
refresh_seconds = 5
unanswered_after_seconds = 90
tail_refresh_millis = 100
agent_refresh_seconds = 20
wheel_notch_lines = 1

[theme]
background = "light"

[dolt]
host = "db.example.invalid"
port = 3306
user = "reader"

[tail.crop]
claude = "claude-code"

[row]
identity = ["glyph", "id", "badge.metadata.blocked_on"]
state    = ["agent", "anomalies", "progress"]
"#;

    const ONE_PROJECT: &str = r#"
[[projects]]
name = "kadath"
path = "/home/user/dev/kadath"
"#;

    #[test]
    fn parses_every_section() {
        let cfg = Config::from_toml(EVERY_SECTION).expect("parses");

        assert_eq!(
            cfg.projects,
            vec![
                Project {
                    name: "arkham".to_string(),
                    path: PathBuf::from("/home/user/arkham"),
                    database: None,
                    user: None,
                    server: None,
                    on_dolt_server: false,
                    address: None,
                    environment_command: None,
                    credential_command: Some("secret-tool lookup tracker arkham".to_string()),
                    prefix: None,
                    poll: Default::default(),
                    events_journal: false,
                    serve: None,
                    badges: Vec::new(),
                    repo: None,
                    worktrees: Vec::new(),
                },
                Project {
                    name: "kadath".to_string(),
                    path: PathBuf::from("/home/user/dev/kadath"),
                    database: None,
                    user: None,
                    server: None,
                    on_dolt_server: false,
                    address: None,
                    environment_command: None,
                    credential_command: Some(
                        "cat /home/user/dev/kadath/.beads-password".to_string()
                    ),
                    prefix: Some("kad".to_string()),
                    poll: Poll::Always,
                    events_journal: true,
                    serve: Some("127.0.0.1:8742".parse().unwrap()),
                    badges: vec![Badge {
                        when: Default::default(),
                        unless: Default::default(),
                        key: "metadata.delivery_pr".to_string(),
                        match_value: None,
                        render: "⇢ kadath/{}".to_string(),
                        link: None,
                        short: None,
                        colour: None,
                        drawn_on: DrawnOn::Own,
                    }],
                    repo: Some("kadath/kadath".to_string()),
                    worktrees: Vec::new(),
                },
            ]
        );
        assert_eq!(
            cfg.roots,
            Roots {
                explicit: BTreeMap::from([
                    (
                        "arkham".to_string(),
                        vec!["a-1".to_string(), "a-9".to_string()]
                    ),
                    ("kadath".to_string(), vec!["b-1".to_string()]),
                ]),
                named_on_the_command_line: BTreeMap::new(),
            }
        );
        assert_eq!(
            cfg.badges,
            vec![
                Badge {
                    when: Default::default(),
                    unless: Default::default(),
                    key: "metadata.delivery_pr".to_string(),
                    match_value: None,
                    render: "⇢ {}".to_string(),
                    link: None,
                    short: None,
                    colour: None,
                    drawn_on: DrawnOn::Own,
                },
                Badge {
                    when: Default::default(),
                    unless: Default::default(),
                    key: "metadata.blocked_on".to_string(),
                    match_value: Some(pattern("human")),
                    render: "⏸ waiting".to_string(),
                    link: None,
                    short: None,
                    colour: None,
                    drawn_on: DrawnOn::Own,
                },
            ]
        );
        assert_eq!(
            cfg.dolt,
            Dolt {
                host: Some("db.example.invalid".to_string()),
                port: Some(3306),
                user: Some("reader".to_string()),
            }
        );
        assert_eq!(cfg.anomalies.stale_claim_days, 7);
        assert_eq!(cfg.join.pane_key, "herdr_pane");
        assert_eq!(cfg.join.agent_session_key, "seat_session");
        assert_eq!(cfg.a2ui.surface_key.as_deref(), Some("layout"));
        assert_eq!(cfg.writable_metadata(), ["layout", "berth", "tide_note"]);
        assert_eq!(
            cfg.changes.socket,
            Some(PathBuf::from("/var/folders/T/beady-eye/changes.sock"))
        );
        assert_eq!(cfg.changes.covered_for_seconds, 90);
        assert_eq!(
            cfg.watcher.socket,
            Some(PathBuf::from("/var/folders/T/beady-eye/watcher.sock"))
        );
        assert_eq!(cfg.gates.poll(), Duration::from_secs(300));
        assert_eq!(cfg.gates.owners, ["example", "miskatonic"]);
        assert_eq!(cfg.gates.excluded_owners, ["dunwich"]);
        assert_eq!(cfg.web.actor().expect("an actor"), "carter");
        assert_eq!(cfg.bd.deadline(), Duration::from_secs(45));
        assert_eq!(cfg.tui.refresh_seconds, 5);
        assert_eq!(cfg.tui.unanswered_after_seconds, 90);
        assert_eq!(cfg.tui.tail_refresh_millis, 100);
        assert_eq!(cfg.tui.agent_refresh(), TimeDelta::seconds(20));
        assert_eq!(cfg.tui.wheel_notch_lines, 1);
        assert_eq!(cfg.theme.background, Background::Light);
        assert_eq!(cfg.tail.crop_for("claude"), Some(Crop::ClaudeCode));
        assert_eq!(
            cfg.row,
            Layout {
                identity: vec![
                    Cell::Glyph,
                    Cell::Id,
                    Cell::Badge("metadata.blocked_on".to_string())
                ],
                title: vec![Cell::Title, Cell::Badges],
                state: vec![Cell::Agent, Cell::Anomalies, Cell::Progress],
                open_id: Colour::Status,
            },
            "a list left out is the default's, and one written is read as written"
        );
    }

    /// A row written without `title` is read as written: a block a reader
    /// emptied is empty, not put back.
    #[test]
    fn a_row_without_title_is_read_as_written() {
        let cfg =
            Config::from_toml(&format!("{ONE_PROJECT}\n[row]\ntitle = []\n")).expect("parses");

        assert_eq!(cfg.row.title, Vec::<Cell>::new());
        assert_eq!(cfg.row.identity, Layout::default().identity);
    }

    /// An open bead's id is drawn in `status` unless the row names a colour
    /// for it, and it may name any colour a badge may.
    #[test]
    fn a_row_names_the_colour_of_an_open_beads_id() {
        let cfg = Config::from_toml(&format!("{ONE_PROJECT}\n[row]\nopen_id = \"identity\"\n"))
            .expect("parses");

        assert_eq!(cfg.row.open_id, Colour::Slot(Slot::Identity));
        assert_eq!(Layout::default().open_id, Colour::Status);
    }

    #[test]
    fn a_row_nobody_wrote_is_the_default() {
        assert_eq!(
            Config::from_toml(ONE_PROJECT).expect("parses").row,
            Layout::default()
        );
    }

    /// A cell the drawer has no rendering for is refused rather than dropped,
    /// with the word the reader wrote in the reason so they can find it.
    #[test]
    fn a_cell_bdi_cannot_draw_refuses_the_config() {
        let err = Config::from_toml(&format!(
            "{ONE_PROJECT}\n[row]\nstate = [\"progress\", \"priority\"]\n"
        ))
        .unwrap_err()
        .to_string();

        assert!(err.contains("priority"), "got: {err}");
    }

    /// A badge no entry configures would draw nothing on any row of any
    /// project, so naming it as a cell is a blank column and is refused.
    #[test]
    fn a_badge_no_entry_configures_refuses_the_config() {
        let err = Config::from_toml(&format!(
            r#"{ONE_PROJECT}
[[badges]]
key    = "metadata.delivery_pr"
render = "⇢ {{}}"

[row]
identity = ["glyph", "id", "badge.metadata.jira"]
"#
        ))
        .unwrap_err()
        .to_string();

        assert!(err.contains("badge.metadata.jira"), "got: {err}");
    }

    /// The check sees every project's badges, so a badge only one project's
    /// own entries configure is a badge some row draws.
    #[test]
    fn a_badge_only_one_project_configures_is_a_cell_every_row_may_name() {
        let cfg = Config::from_toml(
            r#"
[[projects]]
name = "arkham"
path = "/home/user/arkham"

[[projects]]
name = "kadath"
path = "/home/user/dev/kadath"

[[projects.badges]]
key    = "metadata.jira"
render = "{}"

[row]
title = ["title", "badge.metadata.jira", "badges"]
"#,
        )
        .expect("parses");

        assert_eq!(
            cfg.row.title,
            vec![
                Cell::Title,
                Cell::Badge("metadata.jira".to_string()),
                Cell::Badges
            ]
        );
    }

    /// A cell drawn twice would say one thing in two places, so a name
    /// written in two lists, or twice in one, is refused by name.
    #[test]
    fn a_cell_named_twice_refuses_the_config() {
        let err = Config::from_toml(&format!(
            "{ONE_PROJECT}\n[row]\nidentity = [\"glyph\", \"id\"]\nstate = [\"id\", \"agent\"]\n"
        ))
        .unwrap_err()
        .to_string();

        assert!(err.contains("id"), "got: {err}");
        assert!(err.contains("twice"), "got: {err}");
    }

    /// A key the table does not have is refused rather than dropped, as a
    /// project's unknown key is.
    #[test]
    fn a_row_key_bdi_does_not_read_refuses_the_config() {
        let err = Config::from_toml(&format!("{ONE_PROJECT}\n[row]\nfooter = [\"agent\"]\n"))
            .unwrap_err()
            .to_string();

        assert!(err.contains("footer"), "got: {err}");
    }

    /// Silently ignored, a `refresh_second` would have the program refreshing
    /// on a number the reader did not choose.
    #[test]
    fn a_top_level_key_bdi_does_not_read_refuses_the_config() {
        let err = Config::from_toml(&format!("project = []\n{ONE_PROJECT}"))
            .unwrap_err()
            .to_string();

        assert!(err.contains("project"), "got: {err}");
    }

    #[test]
    fn a_roots_key_bdi_does_not_read_refuses_the_config() {
        let err = Config::from_toml(&format!("{ONE_PROJECT}\n[roots]\nimplicit = {{}}\n"))
            .unwrap_err()
            .to_string();

        assert!(err.contains("implicit"), "got: {err}");
    }

    #[test]
    fn an_anomalies_key_bdi_does_not_read_refuses_the_config() {
        let err = Config::from_toml(&format!(
            "{ONE_PROJECT}\n[anomalies]\nstale_claim_day = 3\n"
        ))
        .unwrap_err()
        .to_string();

        assert!(err.contains("stale_claim_day"), "got: {err}");
    }

    /// One setup's rule: every bead labelled `human`, and every gate
    /// labelled `human-move`, should have an agent watching it.
    const WATCHED_BY_SOMEONE: &str = r#"
[[anomalies.unwatched]]
when = { labels = "human" }

[[anomalies.unwatched]]
when = { labels = "human-move", issue_type = "gate" }
"#;

    fn row(fields: &str) -> Bead {
        crate::collect::bd::parse_beads(&format!(
            r#"[{{"id":"kad-1","title":"a bead","status":"open",{fields}}}]"#
        ))
        .expect("the row parses")
        .remove(0)
    }

    #[test]
    fn the_beads_that_want_watching_are_those_a_rule_selects_gates_among_them() {
        let cfg = Config::from_toml(&format!("{ONE_PROJECT}{WATCHED_BY_SOMEONE}")).expect("parses");
        let wants = |fields: &str| cfg.anomalies.wants_watched("kadath", &row(fields));

        assert!(wants(r#""issue_type":"task","labels":["human"]"#));
        assert!(wants(
            r#""issue_type":"gate","labels":["outcome","human-move"]"#
        ));
        assert!(
            !wants(r#""issue_type":"task","labels":["human-move"]"#),
            "the second rule selects gates alone"
        );
        assert!(!wants(r#""issue_type":"gate","labels":["outcome"]"#));
    }

    #[test]
    fn no_bead_wants_watching_where_the_config_names_none() {
        let cfg = Config::from_toml(ONE_PROJECT).expect("parses");

        assert!(!cfg
            .anomalies
            .wants_watched("kadath", &row(r#""labels":["human"]"#)));
    }

    #[test]
    fn a_watch_rule_naming_a_project_that_is_not_configured_refuses_the_config() {
        let refused = Config::from_toml(&format!(
            "{ONE_PROJECT}\n[[anomalies.unwatched]]\nprojects = [\"celephais\"]\n"
        ))
        .unwrap_err()
        .to_string();

        assert_eq!(
            refused,
            "[[anomalies.unwatched]] selects from celephais, but there is no project called \
             celephais; the configured projects are kadath"
        );
    }

    #[test]
    fn a_join_key_bdi_does_not_read_refuses_the_config() {
        let err = Config::from_toml(&format!("{ONE_PROJECT}\n[join]\npane_keys = \"seat\"\n"))
            .unwrap_err()
            .to_string();

        assert!(err.contains("pane_keys"), "got: {err}");
    }

    /// Asking the app anything starts its core, so nothing that was not
    /// written asks it.
    #[test]
    fn the_herdr_app_is_not_read_unless_the_config_says_to() {
        let cfg = Config::from_toml(ONE_PROJECT).unwrap();

        assert_eq!(cfg.hc, None);
    }

    #[test]
    fn an_hc_table_reads_the_app_with_the_session_label_it_names() {
        let cfg = Config::from_toml(&format!(
            "{ONE_PROJECT}\n[hc]\nsession_label = \"claude.session\"\n"
        ))
        .unwrap();

        assert_eq!(
            cfg.hc,
            Some(Hc {
                session_label: Some("claude.session".to_string())
            })
        );
    }

    #[test]
    fn an_empty_hc_table_reads_the_app_with_no_session_label() {
        let cfg = Config::from_toml(&format!("{ONE_PROJECT}\n[hc]\n")).unwrap();

        assert_eq!(cfg.hc, Some(Hc::default()));
    }

    #[test]
    fn an_hc_key_bdi_does_not_read_refuses_the_config() {
        let err = Config::from_toml(&format!("{ONE_PROJECT}\n[hc]\nsession_key = \"x\"\n"))
            .unwrap_err()
            .to_string();

        assert!(err.contains("session_key"), "got: {err}");
    }

    #[test]
    fn a_changes_key_bdi_does_not_read_refuses_the_config() {
        let err = Config::from_toml(&format!(
            "{ONE_PROJECT}\n[changes]\nsockets = \"/run/bdi\"\n"
        ))
        .unwrap_err()
        .to_string();

        assert!(err.contains("sockets"), "got: {err}");
    }

    #[test]
    fn a_tui_key_bdi_does_not_read_refuses_the_config() {
        let err = Config::from_toml(&format!("{ONE_PROJECT}\n[tui]\nrefresh_second = 5\n"))
            .unwrap_err()
            .to_string();

        assert!(err.contains("refresh_second"), "got: {err}");
    }

    #[test]
    fn a_theme_key_bdi_does_not_read_refuses_the_config() {
        let err = Config::from_toml(&format!("{ONE_PROJECT}\n[theme]\nbackgound = \"light\"\n"))
            .unwrap_err()
            .to_string();

        assert!(err.contains("backgound"), "got: {err}");
    }

    fn pattern(source: &str) -> Pattern {
        Pattern::new(source).expect("the pattern compiles")
    }

    /// A bead holding no field a template here names, so a template is filled
    /// from the badge's own value and captures alone.
    fn no_fields() -> Bead {
        crate::collect::bd::parse_beads(r#"[{"id":"p-1","title":"t","status":"open"}]"#)
            .expect("the bead parses")
            .remove(0)
    }

    fn badge(key: &str, render: &str) -> Badge {
        Badge {
            when: Default::default(),
            unless: Default::default(),
            key: key.to_string(),
            match_value: None,
            render: render.to_string(),
            link: None,
            short: None,
            colour: None,
            drawn_on: DrawnOn::Own,
        }
    }

    fn matching(key: &str, value: &str, render: &str) -> Badge {
        Badge {
            when: Default::default(),
            unless: Default::default(),
            match_value: Some(pattern(value)),
            ..badge(key, render)
        }
    }

    fn drawing(name: &str, badges: Vec<Badge>) -> Project {
        Project {
            name: name.to_string(),
            path: PathBuf::from("/home/user").join(name),
            database: None,
            user: None,
            server: None,
            on_dolt_server: false,
            address: None,
            environment_command: None,
            credential_command: None,
            prefix: None,
            poll: Default::default(),
            events_journal: false,
            serve: None,
            badges,
            repo: None,
            worktrees: Vec::new(),
        }
    }

    #[test]
    fn a_projects_badge_stands_where_the_first_global_one_for_its_key_stood() {
        let cfg = Config {
            badges: vec![
                badge("metadata.delivery_pr", "⇢ {}"),
                matching("metadata.blocked_on", "human", "⏸ waiting"),
            ],
            ..Config::naming(vec![drawing(
                "kadath",
                vec![
                    badge("metadata.delivery_pr", "⇢ kadath/{}"),
                    badge("metadata.epic", "▣ {}"),
                ],
            )])
        };

        assert_eq!(
            cfg.badges_for_project("kadath"),
            vec![
                badge("metadata.delivery_pr", "⇢ kadath/{}"),
                badge("metadata.delivery_pr", "⇢ {}"),
                matching("metadata.blocked_on", "human", "⏸ waiting"),
                badge("metadata.epic", "▣ {}"),
            ]
        );
    }

    /// The global list may name one key several times, matched on a different
    /// value each time. A project naming that key is tried ahead of the whole
    /// group and replaces none of it, so the project says what it wants for the
    /// values it names and keeps the shared wording for the rest.
    ///
    /// One entry ahead of two is what makes the precedence visible: the project
    /// draws its own words for `human`, and `dependency` still reaches the
    /// shared entry that reads it.
    #[test]
    fn a_projects_badge_is_tried_ahead_of_every_global_entry_for_its_key() {
        let cfg = Config {
            badges: vec![
                matching("metadata.blocked_on", "human", "⏸ waiting"),
                matching("metadata.blocked_on", "dependency", "⏸ blocked"),
            ],
            ..Config::naming(vec![drawing(
                "kadath",
                vec![matching("metadata.blocked_on", "human", "⏸ ask Ada")],
            )])
        };

        assert_eq!(
            cfg.badges_for_project("kadath"),
            vec![
                matching("metadata.blocked_on", "human", "⏸ ask Ada"),
                matching("metadata.blocked_on", "human", "⏸ waiting"),
                matching("metadata.blocked_on", "dependency", "⏸ blocked"),
            ]
        );
    }

    #[test]
    fn a_project_naming_no_badges_draws_the_global_list() {
        let cfg = Config {
            badges: vec![badge("metadata.delivery_pr", "⇢ {}")],
            ..Config::naming(vec![drawing("arkham", Vec::new())])
        };

        assert_eq!(
            cfg.badges_for_project("arkham"),
            vec![badge("metadata.delivery_pr", "⇢ {}")]
        );
    }

    /// The reader is told about the key they wrote, in the place they wrote
    /// it, rather than about the project that quietly lost it.
    ///
    /// `docs/configuration.md` quotes this sentence, so a badge that gains a
    /// key has to update both.
    #[test]
    fn a_project_key_written_after_its_badges_is_refused_by_the_badge() {
        let misplaced = r#"
[[projects]]
name = "kadath"

[[projects.badges]]
key    = "metadata.delivery_pr"
render = "⇢ kadath/{}"

path = "/home/user/dev/kadath"
"#;

        let refused = Config::from_toml(misplaced).expect_err("a badge has no path");

        let said = refused.to_string();
        assert_eq!(
            said.trim_end(),
            "unknown field `path`, expected one of `key`, `match`, `when`, `unless`, `render`, \
             `short`, `link`, `colour`, `drawn_on`\n\
             in `projects.badges`"
        );
        assert!(!said.contains("missing field"), "{said}");
    }

    /// bd serve takes no host name either, so one written here could never
    /// be where it listens.
    #[test]
    fn a_bd_serve_named_by_a_host_name_is_refused() {
        let named = format!("{ONE_PROJECT}serve = \"localhost:8742\"\n");

        let refused = Config::from_toml(&named).expect_err("a host name is not an address");

        assert!(refused.to_string().contains("serve"), "{refused}");
    }

    /// An actor of nothing but spaces names nobody, so a writable `bdi web`
    /// refuses it as it refuses none, and an actor no command line can carry
    /// to bd is refused too.
    #[test]
    fn a_web_actor_bd_cannot_be_given_is_refused() {
        for written in [
            "",
            "[web]\n",
            "[web]\nactor = \"  \"\n",
            "[web]\nactor = \"car\\u0000ter\"\n",
        ] {
            let cfg = Config::from_toml(&format!("{ONE_PROJECT}{written}")).expect("parses");

            let refused = cfg.web.actor().expect_err("no actor");

            assert!(refused.to_string().contains("[web] actor"), "{refused}");
        }
    }

    #[test]
    fn a_config_of_one_project_gets_every_default() {
        let cfg = Config::from_toml(ONE_PROJECT).expect("parses");

        assert_eq!(cfg.projects[0].credential_command, None);
        assert_eq!(cfg.projects[0].serve, None);
        assert_eq!(cfg.roots, Roots::default());
        assert!(cfg.badges.is_empty());
        assert_eq!(cfg.anomalies.stale_claim_days, 30);
        assert_eq!(cfg.join.pane_key, "agent_pane");
        assert_eq!(cfg.join.agent_session_key, "agent_session");
        assert_eq!(cfg.a2ui.surface_key, None);
        assert_eq!(cfg.writable_metadata(), Vec::<&str>::new());
        assert_eq!(cfg.changes.socket, None);
        assert_eq!(cfg.watcher.socket, None);
        assert_eq!(cfg.changes.covered_for_seconds, 60);
        assert_eq!(cfg.gates.poll_seconds, 60);
        assert!(cfg.gates.owners.is_empty());
        assert!(cfg.gates.excluded_owners.is_empty());
        assert_eq!(cfg.web.actor, None);
        assert_eq!(cfg.bd.deadline(), Duration::from_secs(60));
        assert_eq!(cfg.tui.refresh_seconds, 30);
        assert_eq!(cfg.tui.unanswered_after_seconds, 30);
        assert_eq!(cfg.tui.tail_refresh_millis, 250);
        assert_eq!(cfg.tui.agent_refresh(), TimeDelta::seconds(10));
        assert_eq!(
            cfg.tui.wheel_notch_lines, 3,
            "three lines a notch is the convention a reader who says nothing gets"
        );
        assert_eq!(cfg.theme.background, Background::Dark);
        assert_eq!(
            cfg.tail.crop_for("claude"),
            None,
            "a pane is tailed uncropped unless the reader asked otherwise"
        );
    }

    /// A deadline of no time at all stops every `bd` as it starts, so every
    /// tracker would read as not answering. It is refused instead.
    #[test]
    fn a_deadline_of_no_time_refuses_the_config() {
        let err = Config::from_toml(&format!("{ONE_PROJECT}\n[bd]\ndeadline_seconds = 0\n"))
            .unwrap_err()
            .to_string();

        assert!(err.contains("[bd] deadline_seconds"), "got: {err}");
    }

    /// A deadline past any the clock can hold waits as long as one it can,
    /// rather than stopping `bdi` at its first call.
    #[test]
    fn a_deadline_past_any_the_clock_holds_is_one_it_can() {
        let far_off = Bd {
            deadline_seconds: u64::MAX,
            ..Bd::default()
        };

        assert!(std::time::Instant::now()
            .checked_add(far_off.deadline())
            .is_some());
    }

    /// A crop is chosen by name from the strategies `bdi` ships, so a name it
    /// does not ship is a typo, and a typo answered with no crop at all would
    /// leave the reader looking at the tail they configured away.
    #[test]
    fn a_crop_strategy_bdi_does_not_ship_is_refused() {
        let mistyped = format!("{ONE_PROJECT}\n[tail.crop]\nclaude = \"claude_code\"\n");

        let refused = Config::from_toml(&mistyped).expect_err("a strategy bdi does not ship");

        let said = format!("{refused:#}");
        assert!(said.contains("claude_code"), "{said}");
        assert!(said.contains("claude-code"), "names what it ships: {said}");
    }

    /// And a background the reader misspelled is refused rather than read
    /// as the fallback. A typo answered silently with the default is the
    /// failure the key exists to remove, arriving through the key: the
    /// reader has said which background they are on, believes they have been
    /// heard, and has nothing on screen to tell them otherwise.
    #[test]
    fn a_background_that_is_not_one_of_the_two_is_refused() {
        let mistyped = format!("{ONE_PROJECT}\n[theme]\nbackground = \"Light\"\n");

        let refused =
            Config::from_toml(&mistyped).expect_err("a background bdi has no palette for");

        assert!(refused.to_string().contains("background"), "{refused}");
    }

    /// The interval is written in seconds and read as a duration; nothing
    /// downstream should be doing that arithmetic.
    #[test]
    fn the_refresh_interval_is_read_as_a_duration() {
        let cfg = Config::from_toml(EVERY_SECTION).expect("parses");

        assert_eq!(cfg.tui.refresh(), Duration::from_secs(5));
        assert_eq!(Tui::default().refresh(), Duration::from_secs(30));
    }

    /// The tail's interval is the one written in milliseconds, and it is
    /// read as a duration all the same.
    #[test]
    fn the_tails_interval_is_read_as_a_duration() {
        let cfg = Config::from_toml(EVERY_SECTION).expect("parses");

        assert_eq!(cfg.tui.tail_refresh(), Duration::from_millis(100));
        assert_eq!(Tui::default().tail_refresh(), Duration::from_millis(250));
    }

    /// The same for how long a collection may go unanswered, which is counted
    /// against a `chrono` clock rather than a `std` one because what it dates
    /// is the instant the collection was asked for.
    #[test]
    fn how_long_a_collection_may_go_unanswered_is_read_as_a_duration() {
        let cfg = Config::from_toml(EVERY_SECTION).expect("parses");

        assert_eq!(cfg.tui.unanswered_after(), TimeDelta::seconds(90));
        assert_eq!(Tui::default().unanswered_after(), TimeDelta::seconds(30));
    }

    /// The bound itself, taken off `chrono` rather than written down: the
    /// longest patience an interval can hold is read back as itself, and one
    /// second more is the longest interval there is.
    #[test]
    fn a_patience_longer_than_an_interval_can_hold_is_the_longest_there_is() {
        let longest: u64 = TimeDelta::MAX
            .num_seconds()
            .try_into()
            .expect("the longest interval there is runs forwards");

        assert_eq!(
            patient_for(longest).unanswered_after(),
            TimeDelta::seconds(TimeDelta::MAX.num_seconds())
        );
        assert_eq!(patient_for(longest + 1).unanswered_after(), TimeDelta::MAX);
    }

    /// The other limit, a thousandfold past the one above: a patience too
    /// large to be a signed count of seconds at all. No config file reaches
    /// it — TOML counts in signed 64-bit and refuses the literal — so what
    /// stands here is the crate's own `Tui`, whose fields anything may set,
    /// and nothing but a value up here tells the two limits apart.
    #[test]
    fn a_patience_too_large_to_count_in_signed_seconds_is_the_longest_there_is() {
        assert_eq!(patient_for(u64::MAX).unanswered_after(), TimeDelta::MAX);
    }

    fn patient_for(seconds: u64) -> Tui {
        Tui {
            unanswered_after_seconds: seconds,
            ..Tui::default()
        }
    }

    const TWO_ON_A_SERVER_ONE_CHECKED_OUT: &str = r#"
[dolt]
host = "db.example.invalid"
port = 3306
user = "reader"

[[projects]]
name = "arkham"
database = "arkham"
user = "arkham"
credential_command = "secret-tool lookup tracker arkham"

[[projects]]
name = "dunwich"
database = "dunwich"

[[projects]]
name = "kadath"
path = "/home/user/kadath"
"#;

    /// A host holding no checkout names the tracker by where it sits on the
    /// server, and the entry's own user outranks the one `[dolt]` names.
    #[test]
    fn a_project_may_name_its_database_on_the_server_in_place_of_a_path() {
        let cfg = Config::from_toml(TWO_ON_A_SERVER_ONE_CHECKED_OUT).expect("parses");

        let servers: Vec<_> = cfg.projects.iter().map(|p| p.server.clone()).collect();
        assert_eq!(
            servers,
            [
                Some(Server {
                    host: "db.example.invalid".to_string(),
                    port: 3306,
                    database: "arkham".to_string(),
                    user: "arkham".to_string(),
                }),
                Some(Server {
                    host: "db.example.invalid".to_string(),
                    port: 3306,
                    database: "dunwich".to_string(),
                    user: "reader".to_string(),
                }),
                None,
            ]
        );
    }

    /// The tracker is read in a directory `bdi` keeps for it, one per
    /// database, and a project with a checkout is read where it always was.
    #[test]
    fn a_project_on_a_server_is_read_in_a_directory_kept_for_its_database() {
        let cfg = Config::from_toml(TWO_ON_A_SERVER_ONE_CHECKED_OUT)
            .expect("parses")
            .keeping_trackers_in(Some(Path::new("/home/user/.cache/beady-eye/trackers")))
            .expect("there is somewhere to keep them");

        let paths: Vec<_> = cfg.projects.iter().map(|p| p.path.clone()).collect();
        assert_eq!(
            paths,
            [
                PathBuf::from("/home/user/.cache/beady-eye/trackers/arkham"),
                PathBuf::from("/home/user/.cache/beady-eye/trackers/dunwich"),
                PathBuf::from("/home/user/kadath"),
            ]
        );
    }

    #[test]
    fn a_project_on_a_server_with_nowhere_to_keep_its_directory_is_refused() {
        let err = Config::from_toml(TWO_ON_A_SERVER_ONE_CHECKED_OUT)
            .expect("parses")
            .keeping_trackers_in(None)
            .unwrap_err()
            .to_string();

        assert!(err.contains("arkham"), "got: {err}");
    }

    #[test]
    fn a_config_naming_no_project_on_a_server_needs_nowhere_to_keep_one() {
        let cfg = Config::from_toml(ONE_PROJECT).expect("parses");

        assert_eq!(cfg.clone().keeping_trackers_in(None).ok(), Some(cfg));
    }

    /// A project on a server has no directory of its own, so no pane and no
    /// directory `bdi` starts in is put down to it.
    #[test]
    fn a_project_on_a_server_holds_no_directory() {
        let cfg = Config::from_toml(TWO_ON_A_SERVER_ONE_CHECKED_OUT)
            .expect("parses")
            .keeping_trackers_in(Some(Path::new("/home/user/.cache/beady-eye/trackers")))
            .expect("there is somewhere to keep them");

        assert_eq!(
            cfg.projects[0].holds(Path::new("/home/user/.cache/beady-eye/trackers/arkham")),
            None
        );
    }

    /// Two entries reach alike only where they reach the same database on the
    /// same server, since the directory kept for each is named for the
    /// database alone.
    #[test]
    fn projects_on_two_servers_do_not_reach_alike() {
        let on = |host: &str| {
            Config::from_toml(&format!(
                "[dolt]\nhost = \"{host}\"\nport = 3306\nuser = \"reader\"\n[[projects]]\nname = \"arkham\"\ndatabase = \"arkham\"\n"
            ))
            .expect("parses")
            .keeping_trackers_in(Some(Path::new("/k")))
            .expect("kept")
            .projects[0]
                .reach()
        };

        assert_ne!(on("db.example.invalid"), on("other.example.invalid"));
    }

    /// The checkout still says which database and user are the tracker's, so
    /// the entry takes no more from `[dolt]` than where the server listens.
    #[test]
    fn a_checkout_said_to_be_on_the_dolt_server_is_reached_at_its_address() {
        let cfg = Config::from_toml(
            r#"
[dolt]
host = "db.example.invalid"
port = 3306
user = "reader"

[[projects]]
name = "arkham"
path = "/home/user/arkham"
on_dolt_server = true

[[projects]]
name = "dunwich"
path = "/home/user/dunwich"
"#,
        )
        .expect("parses");

        let reached: Vec<_> = cfg
            .projects
            .iter()
            .map(|p| (p.address.clone(), p.server.clone()))
            .collect();
        assert_eq!(
            reached,
            [
                (
                    Some(Address {
                        host: "db.example.invalid".to_string(),
                        port: 3306,
                    }),
                    None
                ),
                (None, None),
            ]
        );
    }

    /// The watcher and the view compare how each reaches a project, so an
    /// entry moved onto the server is not taken for the one before the move.
    #[test]
    fn a_checkout_on_the_dolt_server_does_not_reach_as_one_that_is_not() {
        let reaching = |on_dolt_server: bool| {
            Config::from_toml(&format!(
                "[dolt]\nhost = \"db.example.invalid\"\nport = 3306\n[[projects]]\nname = \"arkham\"\npath = \"/home/user/arkham\"\non_dolt_server = {on_dolt_server}\n"
            ))
            .expect("parses")
            .projects[0]
                .reach()
        };

        assert_ne!(reaching(true), reaching(false));
    }

    #[test]
    fn a_checkout_on_a_dolt_server_the_config_does_not_place_is_refused() {
        for (dolt, missing) in [
            ("", "host"),
            ("[dolt]\nhost = \"db.example.invalid\"\n", "port"),
        ] {
            let err = Config::from_toml(&format!(
                "{dolt}[[projects]]\nname = \"arkham\"\npath = \"/home/user/arkham\"\non_dolt_server = true\n"
            ))
            .unwrap_err()
            .to_string();

            assert!(
                err.contains("arkham") && err.contains(missing),
                "got: {err}"
            );
        }
    }

    /// A project naming a database already sits on the `[dolt]` server, so
    /// the key could only repeat it or contradict it.
    #[test]
    fn a_project_naming_a_database_and_on_dolt_server_is_refused() {
        let err = Config::from_toml(
            "[dolt]\nhost = \"db.example.invalid\"\nport = 3306\nuser = \"reader\"\n[[projects]]\nname = \"arkham\"\ndatabase = \"arkham\"\non_dolt_server = true\n",
        )
        .unwrap_err()
        .to_string();

        assert!(
            err.contains("arkham") && err.contains("on_dolt_server"),
            "got: {err}"
        );
    }

    #[test]
    fn a_project_naming_both_a_path_and_a_database_is_refused() {
        let err = Config::from_toml(
            "[dolt]\nhost = \"db.example.invalid\"\n[[projects]]\nname = \"arkham\"\npath = \"/home/user/arkham\"\ndatabase = \"arkham\"\n",
        )
        .unwrap_err()
        .to_string();

        assert!(err.contains("arkham") && err.contains("both"), "got: {err}");
    }

    #[test]
    fn a_project_naming_neither_a_path_nor_a_database_is_refused() {
        let err = Config::from_toml("[[projects]]\nname = \"arkham\"\n")
            .unwrap_err()
            .to_string();

        assert!(
            err.contains("arkham") && err.contains("neither"),
            "got: {err}"
        );
    }

    #[test]
    fn a_database_with_no_host_to_find_it_on_is_refused() {
        let err = Config::from_toml("[[projects]]\nname = \"arkham\"\ndatabase = \"arkham\"\n")
            .unwrap_err()
            .to_string();

        assert!(
            err.contains("arkham") && err.contains("[dolt]"),
            "got: {err}"
        );
    }

    /// bd takes a port or a user it is not told from wherever else it finds
    /// one, the shell `bdi` was started in included, so a database entry
    /// says both.
    #[test]
    fn a_database_with_no_port_to_find_it_on_is_refused() {
        let err = Config::from_toml(
            "[dolt]\nhost = \"db.example.invalid\"\nuser = \"reader\"\n[[projects]]\nname = \"arkham\"\ndatabase = \"arkham\"\n",
        )
        .unwrap_err()
        .to_string();

        assert!(err.contains("arkham") && err.contains("port"), "got: {err}");
    }

    #[test]
    fn a_database_with_no_user_to_read_it_as_is_refused() {
        let err = Config::from_toml(
            "[dolt]\nhost = \"db.example.invalid\"\nport = 3306\n[[projects]]\nname = \"arkham\"\ndatabase = \"arkham\"\n",
        )
        .unwrap_err()
        .to_string();

        assert!(err.contains("arkham") && err.contains("user"), "got: {err}");
    }

    /// bd reads a checkout's user from the checkout, so a user written beside
    /// a path would be one `bdi` silently never passes on.
    #[test]
    fn a_user_beside_a_path_is_refused() {
        let err = Config::from_toml(
            "[[projects]]\nname = \"arkham\"\npath = \"/home/user/arkham\"\nuser = \"arkham\"\n",
        )
        .unwrap_err()
        .to_string();

        assert!(err.contains("arkham") && err.contains("user"), "got: {err}");
    }

    /// The directory is named for the database, so a database that is not a
    /// single plain name could put it anywhere.
    #[test]
    fn a_database_that_would_name_some_other_directory_is_refused() {
        for database in ["..", "a/b", ""] {
            let err = Config::from_toml(&format!(
                "[dolt]\nhost = \"db.example.invalid\"\n[[projects]]\nname = \"arkham\"\ndatabase = \"{database}\"\n"
            ))
            .unwrap_err()
            .to_string();

            assert!(err.contains("database"), "{database:?} got: {err}");
        }
    }

    /// A project that says nothing polls until a producer covers it, and one
    /// that names `poll` has said which it wants whatever covers it.
    #[test]
    fn a_project_polls_until_covered_unless_it_says_which_it_wants() {
        for (key, poll) in [
            ("", Poll::UntilCovered),
            ("poll = true\n", Poll::Always),
            ("poll = false\n", Poll::Never),
        ] {
            let cfg = Config::from_toml(&format!("{ONE_PROJECT}{key}")).expect("parses");

            assert_eq!(cfg.projects[0].poll, poll, "with {key:?}");
        }
    }

    /// bd serve's stream carries only the writes bd journalled, so a project
    /// naming one keeps its poll unless it says it trusts the stream alone.
    #[test]
    fn a_project_naming_serve_keeps_its_poll_unless_it_says_otherwise() {
        for (key, poll) in [
            ("", Poll::Always),
            ("poll = true\n", Poll::Always),
            ("poll = false\n", Poll::Never),
        ] {
            let entry = format!("{ONE_PROJECT}serve = \"127.0.0.1:8742\"\n{key}");
            let cfg = Config::from_toml(&entry).expect("parses");

            assert_eq!(cfg.projects[0].poll, poll, "with {key:?}");
        }
    }

    const ONE_ENTERED_WITH_DIRENV: &str = r#"
[[projects]]
name = "kadath"
path = "/home/user/dev/kadath"
environment_command = "direnv exec ."
"#;

    /// The wrapper is what the config names. What `bdi` runs inside it is
    /// `bdi`'s own business, so the reader writes no probe.
    #[test]
    fn a_project_may_name_the_command_that_gives_its_environment() {
        let cfg = Config::from_toml(ONE_ENTERED_WITH_DIRENV).expect("parses");

        assert_eq!(
            cfg.projects[0].environment_command,
            Some(Command::Line("direnv exec .".to_string()))
        );
    }

    const ENTERED_WITH_A_SPACE_IN_AN_ARGUMENT: &str = r#"
[[projects]]
name = "kadath"
path = "/home/user/dev/kadath"
environment_command = ["nix", "develop", ".#dev shell", "-c"]
"#;

    /// A line is split on whitespace and no quoting is honoured, so an
    /// argument holding a space is written as a list instead. Without this
    /// the config would name one argv and `bdi` would run another.
    #[test]
    fn an_argument_holding_a_space_is_written_as_a_list() {
        let cfg = Config::from_toml(ENTERED_WITH_A_SPACE_IN_AN_ARGUMENT).expect("parses");

        assert_eq!(
            cfg.projects[0]
                .environment_command
                .as_ref()
                .expect("the project named one")
                .words(),
            vec!["nix", "develop", ".#dev shell", "-c"],
        );
    }

    /// The common case is a line, and it is the same command either way
    /// round.
    #[test]
    fn a_line_and_a_list_of_its_words_name_the_same_command() {
        assert_eq!(
            Command::Line("direnv exec .".to_string()).words(),
            Command::Words(vec!["direnv".into(), "exec".into(), ".".into()]).words(),
        );
    }

    const ENTERED_SOME_OTHER_WAY: &str = r#"
[[projects]]
name = "kadath"
path = "/home/user/dev/kadath"
environment_command = "nix develop -c"
"#;

    /// Any wrapper that runs a command, not a list `bdi` holds. nix and mise
    /// are reached by a config that names them and by no change here, which
    /// is the whole of why the enum went.
    #[test]
    fn a_mechanism_bdi_has_never_heard_of_is_named_the_same_way() {
        let cfg = Config::from_toml(ENTERED_SOME_OTHER_WAY).expect("parses");

        assert_eq!(
            cfg.projects[0].environment_command,
            Some(Command::Line("nix develop -c".to_string()))
        );
    }

    /// An empty command is refused, both ways it can be written. `bdi`
    /// appends its own probe, so an empty one would run `env -0` alone and
    /// hand back the ambient environment — the project read in `bdi`'s
    /// environment while its config says otherwise, which is the silent
    /// wrong read the whole setting exists to close.
    #[test]
    fn an_environment_command_with_no_program_in_it_is_refused() {
        for empty in [r#""""#, r#"" ""#, "[]", r#"[""]"#, r#"["", "exec"]"#] {
            let err = Config::from_toml(&format!(
                r#"
[[projects]]
name = "kadath"
path = "/home/user/dev/kadath"
environment_command = {empty}
"#
            ))
            .unwrap_err()
            .to_string();

            assert!(err.contains("kadath"), "for {empty}, got: {err}");
            assert!(
                err.contains("environment_command"),
                "for {empty}, got: {err}"
            );
        }
    }

    const ENTERED_THE_OLD_WAY: &str = r#"
[[projects]]
name = "kadath"
path = "/home/user/dev/kadath"
environment = "direnv"
"#;

    /// A config written against the `environment` key is refused rather than
    /// ignored. serde drops an unknown field by default, so without this the
    /// setup that most needs the new key — one already naming direnv — would
    /// be read in `bdi`'s own environment instead, silently, which is the
    /// failure the key exists to stop.
    #[test]
    fn a_config_still_naming_the_key_this_replaced_is_refused() {
        let err = Config::from_toml(ENTERED_THE_OLD_WAY)
            .unwrap_err()
            .to_string();

        assert!(err.contains("environment"), "got: {err}");
    }

    const TWO_PROJECTS: &str = r#"
[[projects]]
name = "arkham"
path = "/home/user/arkham"
credential_command = "secret-tool lookup tracker arkham"

[[projects]]
name = "kadath"
path = "/home/user/dev/kadath"
credential_command = "cat /home/user/dev/kadath/.beads-password"
"#;

    const ROOT_IN_NO_CONFIGURED_PROJECT: &str = r#"
[[projects]]
name = "arkham"
path = "/home/user/arkham"
credential_command = "secret-tool lookup tracker arkham"

[[projects]]
name = "kadath"
path = "/home/user/dev/kadath"
credential_command = "cat /home/user/dev/kadath/.beads-password"

[roots.explicit]
cinder = ["c-1"]
"#;

    #[test]
    fn an_explicit_root_under_a_project_the_config_does_not_name_is_rejected() {
        let err = Config::from_toml(ROOT_IN_NO_CONFIGURED_PROJECT)
            .unwrap_err()
            .to_string();

        assert!(err.contains("cinder"), "got: {err}");
        assert!(err.contains("arkham"), "got: {err}");
        assert!(err.contains("kadath"), "got: {err}");
    }

    const ROOT_IN_A_SECOND_PROJECT: &str = r#"
[[projects]]
name = "arkham"
path = "/home/user/arkham"
credential_command = "secret-tool lookup tracker arkham"

[[projects]]
name = "kadath"
path = "/home/user/dev/kadath"
credential_command = "cat /home/user/dev/kadath/.beads-password"

[roots.explicit]
kadath = ["b-7"]
"#;

    const ONE_NAME_ON_TWO_PROJECTS: &str = r#"
[[projects]]
name = "arkham"
path = "/home/user/arkham"
credential_command = "secret-tool lookup tracker arkham"

[[projects]]
name = "arkham"
path = "/home/user/dev/arkham-fork"
credential_command = "cat /home/user/dev/arkham-fork/.beads-password"
"#;

    #[test]
    fn two_projects_of_one_name_are_rejected() {
        let err = Config::from_toml(ONE_NAME_ON_TWO_PROJECTS)
            .unwrap_err()
            .to_string();

        assert!(err.contains("arkham"), "got: {err}");
    }

    fn two_projects() -> Config {
        Config::from_toml(TWO_PROJECTS).expect("the config parses")
    }

    #[test]
    fn a_qualified_root_from_the_command_line_goes_to_the_project_it_names() {
        let cfg = two_projects()
            .with_roots_named_on_the_command_line(&["kadath:b-7".to_string()])
            .expect("kadath is configured");

        assert_eq!(
            cfg.roots.named_on_the_command_line,
            BTreeMap::from([("kadath".to_string(), vec!["b-7".to_string()])])
        );
    }

    #[test]
    fn a_root_from_the_command_line_is_kept_apart_from_those_the_config_names() {
        let cfg = Config::from_toml(EVERY_SECTION)
            .expect("the config parses")
            .with_roots_named_on_the_command_line(&["arkham:a-3".to_string()])
            .expect("arkham is configured");

        assert_eq!(cfg.roots.explicit["arkham"], ["a-1", "a-9"]);
        assert_eq!(cfg.roots.named_on_the_command_line["arkham"], ["a-3"]);
    }

    #[test]
    fn a_bare_root_belongs_to_the_only_project_there_is() {
        let cfg = Config::from_toml(ONE_PROJECT)
            .expect("the config parses")
            .with_roots_named_on_the_command_line(&["b-7".to_string()])
            .expect("there is only one project it can mean");

        assert_eq!(
            cfg.roots.named_on_the_command_line,
            BTreeMap::from([("kadath".to_string(), vec!["b-7".to_string()])])
        );
    }

    #[test]
    fn a_bare_root_with_several_projects_configured_is_rejected() {
        let err = two_projects()
            .with_roots_named_on_the_command_line(&["b-7".to_string()])
            .unwrap_err()
            .to_string();

        assert!(err.contains("b-7"), "got: {err}");
        assert!(err.contains("arkham"), "got: {err}");
        assert!(err.contains("kadath"), "got: {err}");
    }

    #[test]
    fn a_root_from_the_command_line_naming_no_configured_project_is_rejected() {
        let err = two_projects()
            .with_roots_named_on_the_command_line(&["cinder:c-1".to_string()])
            .unwrap_err()
            .to_string();

        assert!(err.contains("cinder"), "got: {err}");
        assert!(err.contains("kadath"), "got: {err}");
    }

    #[test]
    fn a_root_that_is_all_colon_and_no_bead_is_rejected() {
        for named in ["arkham:", ":a-1", ":"] {
            let err = two_projects()
                .with_roots_named_on_the_command_line(&[named.to_string()])
                .unwrap_err()
                .to_string();

            assert!(err.contains(named), "got: {err}");
        }
    }

    /// The projects a config reads, by name and in its order.
    fn read_by(cfg: &Config) -> Vec<&str> {
        cfg.read().map(|p| p.name.as_str()).collect()
    }

    /// Scoping is what stops a reader working in one project paying for the
    /// others: every site that gathers reads the projects through `read`, so
    /// a project outside the scope is one nothing can go and read.
    #[test]
    fn a_scope_reads_only_the_projects_it_names() {
        let cfg = two_projects()
            .scoped_to(&["kadath".to_string()])
            .expect("kadath is configured");

        assert_eq!(read_by(&cfg), ["kadath"]);
    }

    /// The projects a scope leaves out stay known. A pane is placed by which
    /// configured project holds its directory, and a run that had forgotten
    /// the other projects would report every pane on another desktop as in a
    /// directory no project covers.
    #[test]
    fn a_scope_leaves_the_config_naming_every_project() {
        let cfg = two_projects()
            .scoped_to(&["kadath".to_string()])
            .expect("kadath is configured");

        assert_eq!(names_of(&cfg.projects), ["arkham", "kadath"]);
        assert!(cfg.reads("kadath"));
        assert!(!cfg.reads("arkham"));
    }

    /// The forest is drawn in the order the config names, so a scope is a
    /// filter over the config rather than a running order of its own.
    #[test]
    fn a_scope_leaves_the_projects_it_keeps_in_the_order_the_config_names() {
        let cfg = two_projects()
            .scoped_to(&["kadath".to_string(), "arkham".to_string()])
            .expect("both are configured");

        assert_eq!(read_by(&cfg), ["arkham", "kadath"]);
    }

    /// Asking for no particular project is not asking for none. What decides
    /// it is whether a scope was requested, never how many projects one
    /// selected — a `bdi` run with no arguments has to start.
    #[test]
    fn naming_no_project_leaves_every_project() {
        let cfg = two_projects()
            .scoped_to(&[])
            .expect("a scope of nothing scopes nothing");

        assert_eq!(read_by(&cfg), ["arkham", "kadath"]);
        assert_eq!(cfg.scope, Scope::Everything);
    }

    /// The directory `bdi` is started in decides the read set: the project
    /// holding it is the one read, and the scope says the directory chose.
    #[test]
    fn the_project_holding_the_directory_is_the_one_read() {
        let cfg =
            two_projects().scoped_to_the_project_holding(Path::new("/home/user/dev/kadath/src"));

        assert_eq!(read_by(&cfg), ["kadath"]);
        assert_eq!(
            cfg.scope,
            Scope::Directory {
                project: "kadath".to_string(),
                widened: Vec::new(),
            }
        );
        assert_eq!(
            names_of(&cfg.projects),
            ["arkham", "kadath"],
            "the projects the directory left out stay known"
        );
    }

    /// A repository inside another resolves to the inner one, which is the
    /// tie the join already breaks the same way when it places a pane.
    #[test]
    fn the_deepest_project_holding_the_directory_is_the_one_read() {
        let cfg = Config::from_toml(
            r#"
[[projects]]
name = "outer"
path = "/home/user/dev"

[[projects]]
name = "inner"
path = "/home/user/dev/inner"
"#,
        )
        .expect("the config parses")
        .scoped_to_the_project_holding(Path::new("/home/user/dev/inner/src"));

        assert_eq!(read_by(&cfg), ["inner"]);
    }

    /// Started outside every configured project there is nothing to scope to
    /// and nothing was asked for, so `bdi` reads everything, as it does today.
    #[test]
    fn a_directory_no_project_holds_leaves_every_project_read() {
        let cfg = two_projects().scoped_to_the_project_holding(Path::new("/home/user/elsewhere"));

        assert_eq!(read_by(&cfg), ["arkham", "kadath"]);
        assert_eq!(cfg.scope, Scope::Everything);
    }

    /// A positional under a project the directory left out widens the read
    /// set to that project: `bdi meadow:mdw-1` from another project's desktop
    /// reads both. Only an explicit `--project` makes that a contradiction.
    #[test]
    fn a_root_under_a_project_the_directory_left_out_widens_the_read_set() {
        let cfg = two_projects()
            .scoped_to_the_project_holding(Path::new("/home/user/dev/kadath"))
            .with_roots_named_on_the_command_line(&["arkham:a-1".to_string()])
            .expect("a root elsewhere widens a scope the directory chose");

        assert_eq!(read_by(&cfg), ["arkham", "kadath"]);
        assert_eq!(
            cfg.roots.named_on_the_command_line,
            BTreeMap::from([("arkham".to_string(), vec!["a-1".to_string()])])
        );
        assert_eq!(
            cfg.scope,
            Scope::Directory {
                project: "kadath".to_string(),
                widened: vec!["arkham".to_string()],
            }
        );
    }

    /// A bare id belongs to the one project being read, however the scope
    /// that left one was arrived at.
    #[test]
    fn a_bare_root_belongs_to_the_project_the_directory_chose() {
        let cfg = two_projects()
            .scoped_to_the_project_holding(Path::new("/home/user/dev/kadath"))
            .with_roots_named_on_the_command_line(&["b-7".to_string()])
            .expect("the directory leaves only kadath");

        assert_eq!(
            cfg.roots.named_on_the_command_line,
            BTreeMap::from([("kadath".to_string(), vec!["b-7".to_string()])])
        );
    }

    /// A scope that quietly selected less than it named would start `bdi` on
    /// a forest the reader did not ask for and could not tell from the one
    /// they did, so a name matching nothing is refused the way every other
    /// unknown project name here is.
    #[test]
    fn a_scope_naming_no_configured_project_is_rejected() {
        let err = two_projects()
            .scoped_to(&["cinder".to_string()])
            .unwrap_err()
            .to_string();

        assert!(err.contains("cinder"), "got: {err}");
        assert!(err.contains("arkham"), "got: {err}");
        assert!(err.contains("kadath"), "got: {err}");
    }

    /// A root the *config* names under an excluded project is not the
    /// contradiction the command line can state, and is allowed. What is
    /// refused is a scope and a positional asking for opposite things in one
    /// invocation; a config root is a standing preference this run overrides,
    /// and a tree the reader excluded is silent by the same rule that makes
    /// scoping itself silent.
    ///
    /// The entry stays where it is rather than being pruned. It is only ever
    /// read inside a project's own collection, so an entry under a project no
    /// collection reaches is never consulted, and taking it out would be work
    /// to reach the state leaving it alone already gives.
    #[test]
    fn a_configured_root_under_a_project_the_scope_left_out_is_kept_and_unread() {
        let cfg = Config::from_toml(ROOT_IN_A_SECOND_PROJECT)
            .expect("the config parses")
            .scoped_to(&["arkham".to_string()])
            .expect("a config root elsewhere is not a contradiction");

        assert_eq!(read_by(&cfg), ["arkham"]);
        assert_eq!(
            cfg.roots.explicit["kadath"],
            ["b-7"],
            "nothing reads it, so nothing has to take it out"
        );
    }

    /// A root in a project the scope left out asks `bdi` to draw a tree out
    /// of a tracker it was told not to read. Refusing says so; keeping it
    /// would put the root in `roots.explicit` under a project no collection
    /// ever reaches, where nothing reads it and nothing reports it.
    #[test]
    fn a_root_naming_a_project_the_scope_left_out_is_rejected() {
        let err = two_projects()
            .scoped_to(&["arkham".to_string()])
            .expect("arkham is configured")
            .with_roots_named_on_the_command_line(&["kadath:b-7".to_string()])
            .unwrap_err()
            .to_string();

        assert!(err.contains("kadath"), "got: {err}");
        assert!(err.contains("arkham"), "got: {err}");
    }

    /// What a bare id was ever ambiguous about is which of the trackers being
    /// read holds it, so a scope that leaves one project settles it.
    #[test]
    fn a_bare_root_belongs_to_the_only_project_a_scope_leaves() {
        let cfg = two_projects()
            .scoped_to(&["kadath".to_string()])
            .expect("kadath is configured")
            .with_roots_named_on_the_command_line(&["b-7".to_string()])
            .expect("the scope leaves only kadath");

        assert_eq!(
            cfg.roots.named_on_the_command_line,
            BTreeMap::from([("kadath".to_string(), vec!["b-7".to_string()])])
        );
    }

    #[test]
    fn config_without_projects_is_rejected() {
        let err = Config::from_toml("[roots]\n").unwrap_err();
        assert!(err.to_string().contains("no projects"), "got: {err}");
    }

    /// `[roots] metadata_keys` marked live work while discovery took only two
    /// statuses. Every unfinished bead is a root now, so a key could name
    /// nothing the statuses do not, and the field went with the feature. A
    /// config still naming it is told so, rather than having it read and
    /// ignored.
    #[test]
    fn a_config_naming_the_retired_metadata_keys_is_told_the_field_is_gone() {
        let err = Config::from_toml(
            r#"
[[projects]]
name = "arkham"
path = "/home/user/arkham"

[roots]
metadata_keys = ["working_topic"]
"#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("metadata_keys"), "got: {err}");
        assert!(err.to_string().contains("no longer used"), "got: {err}");
    }

    #[test]
    fn badge_without_match_renders_any_value() {
        let b = Badge {
            when: Default::default(),
            unless: Default::default(),
            key: "metadata.delivery_pr".to_string(),
            match_value: None,
            render: "⇢ {}".to_string(),
            link: None,
            short: None,
            colour: None,
            drawn_on: DrawnOn::Own,
        };
        assert_eq!(
            b.apply("owner/repo#7", &no_fields()),
            Some("⇢ owner/repo#7".to_string())
        );
    }

    /// What anchoring buys, stated over every pair a corpus makes rather
    /// than over one example. `match` was an exact-value test before it was
    /// a pattern, so a config written then names one value and no other:
    /// unanchored, `human` would begin drawing on `inhumane`.
    #[test]
    fn a_match_written_as_a_literal_draws_on_that_value_and_no_other() {
        let values = ["human", "dependency", "pr", "a", "owner/repo#7", "⏸"];
        let anything_near = |v: &str| {
            [
                v.to_string(),
                format!("in{v}"),
                format!("{v}e"),
                format!("in{v}e"),
                format!("{v} {v}"),
                format!(" {v}"),
                format!("{v}\n"),
                v.to_uppercase(),
                String::new(),
            ]
        };

        for value in values {
            let badge = Badge {
                when: Default::default(),
                unless: Default::default(),
                key: "metadata.blocked_on".to_string(),
                match_value: Some(pattern(value)),
                render: "drawn".to_string(),
                link: None,
                short: None,
                colour: None,
                drawn_on: DrawnOn::Own,
            };
            for candidate in values.iter().flat_map(|v| anything_near(v)) {
                assert_eq!(
                    badge.apply(&candidate, &no_fields()).is_some(),
                    candidate == value,
                    "{value:?} against {candidate:?}"
                );
            }
        }
    }

    #[test]
    fn render_substitutes_a_capture_by_name_and_braces_by_the_whole_value() {
        let b = Badge {
            when: Default::default(),
            unless: Default::default(),
            key: "metadata.delivery_pr".to_string(),
            match_value: Some(pattern(r"[^/]+/(?<repo>[^#]+)#(?<number>[0-9]+)")),
            render: "⇢ {repo} #{number} of {}".to_string(),
            link: None,
            short: None,
            colour: None,
            drawn_on: DrawnOn::Own,
        };
        assert_eq!(
            b.apply("owner/arkham#7", &no_fields()),
            Some("⇢ arkham #7 of owner/arkham#7".to_string())
        );
        assert_eq!(b.apply("owner/arkham", &no_fields()), None);
    }

    #[test]
    fn braces_written_around_the_braces_are_drawn_around_the_value() {
        let b = Badge {
            when: Default::default(),
            unless: Default::default(),
            key: "metadata.delivery_pr".to_string(),
            match_value: None,
            render: "{{}}".to_string(),
            link: None,
            short: None,
            colour: None,
            drawn_on: DrawnOn::Own,
        };
        assert_eq!(
            b.apply("owner/repo#7", &no_fields()),
            Some("{owner/repo#7}".to_string())
        );
    }

    /// A value is placed, never read: what a capture took is not itself a
    /// template, however it happens to be spelled.
    #[test]
    fn a_value_spelled_like_a_placeholder_is_placed_and_not_read() {
        let b = Badge {
            when: Default::default(),
            unless: Default::default(),
            key: "metadata.working_topic".to_string(),
            match_value: Some(pattern(r"(?<channel>[^/]+)/(?<topic>.+)")),
            render: "{channel} · {topic}".to_string(),
            link: None,
            short: None,
            colour: None,
            drawn_on: DrawnOn::Own,
        };
        assert_eq!(
            b.apply("{topic}/arkham", &no_fields()),
            Some("{topic} · arkham".to_string())
        );
    }

    /// A `link` is a template over the same captures `render` reads, which is
    /// what lets one global list build a URL out of a reference held as
    /// `owner/repo#number`: a `render` alone has no way to name a host.
    #[test]
    fn a_link_is_built_from_the_captures_render_reads() {
        let b = Badge {
            when: Default::default(),
            unless: Default::default(),
            key: "metadata.delivery_pr".to_string(),
            match_value: Some(pattern(r"(?<owner>[^/]+)/(?<repo>[^#]+)#(?<number>[0-9]+)")),
            render: "⇢ #{number}".to_string(),
            link: Some("https://forge.invalid/{owner}/{repo}/pull/{number}".to_string()),
            short: None,
            colour: None,
            drawn_on: DrawnOn::Own,
        };
        assert_eq!(
            b.apply("dunwich/arkham#7", &no_fields()),
            Some("⇢ #7".to_string())
        );
        assert_eq!(
            b.link_for("dunwich/arkham#7", &no_fields()),
            Some("https://forge.invalid/dunwich/arkham/pull/7".to_string())
        );
    }

    /// A capture the pattern names but this value never supplied leaves the
    /// badge with no link. A `delivery_pr` is held as a bare number as well
    /// as a qualified reference, and a URL built round an owner and a
    /// repository that were never there points somewhere else entirely.
    #[test]
    fn a_link_missing_one_of_its_captures_is_no_link_at_all() {
        let b = Badge {
            when: Default::default(),
            unless: Default::default(),
            key: "metadata.delivery_pr".to_string(),
            match_value: Some(pattern(
                r"(?:(?<owner>[^/]+)/(?<repo>[^#]+))?#?(?<number>[0-9]+)",
            )),
            render: "⇢ #{number}".to_string(),
            link: Some("https://forge.invalid/{owner}/{repo}/pull/{number}".to_string()),
            short: None,
            colour: None,
            drawn_on: DrawnOn::Own,
        };
        assert_eq!(b.apply("12", &no_fields()), Some("⇢ #12".to_string()));
        assert_eq!(b.link_for("12", &no_fields()), None);
        assert_eq!(
            b.link_for("dunwich/arkham#12", &no_fields()),
            Some("https://forge.invalid/dunwich/arkham/pull/12".to_string())
        );
    }

    /// And a name the pattern has no capture for at all, which is the same
    /// mistake written in the config rather than met in a value.
    #[test]
    fn a_link_naming_a_capture_the_pattern_never_had_is_no_link() {
        let b = Badge {
            when: Default::default(),
            unless: Default::default(),
            key: "metadata.delivery_pr".to_string(),
            match_value: Some(pattern(r"(?<number>[0-9]+)")),
            render: "⇢ #{number}".to_string(),
            link: Some("https://forge.invalid/{repo}/pull/{number}".to_string()),
            short: None,
            colour: None,
            drawn_on: DrawnOn::Own,
        };
        assert_eq!(b.link_for("12", &no_fields()), None);
    }

    #[test]
    fn a_badge_that_does_not_apply_points_nowhere() {
        let b = Badge {
            when: Default::default(),
            unless: Default::default(),
            key: "metadata.blocked_on".to_string(),
            match_value: Some(pattern("human")),
            render: "⏸ waiting".to_string(),
            link: Some("https://forge.invalid/waiting".to_string()),
            short: None,
            colour: None,
            drawn_on: DrawnOn::Own,
        };
        assert_eq!(
            b.link_for("human", &no_fields()),
            Some("https://forge.invalid/waiting".to_string())
        );
        assert_eq!(b.link_for("dependency", &no_fields()), None);
    }

    #[test]
    fn a_badge_whose_config_names_no_link_points_nowhere() {
        let b = Badge {
            when: Default::default(),
            unless: Default::default(),
            key: "metadata.delivery_pr".to_string(),
            match_value: None,
            render: "⇢ {}".to_string(),
            link: None,
            short: None,
            colour: None,
            drawn_on: DrawnOn::Own,
        };
        assert_eq!(b.link_for("dunwich/arkham#7", &no_fields()), None);
    }

    /// A `short` is a template over the same captures, so a badge says itself
    /// twice at two lengths out of one reading of the value.
    #[test]
    fn a_short_form_is_built_from_the_captures_render_reads() {
        let b = Badge {
            when: Default::default(),
            unless: Default::default(),
            key: "metadata.delivery_pr".to_string(),
            match_value: Some(pattern(r"(?<owner>[^/]+)/(?<repo>[^#]+)#(?<number>[0-9]+)")),
            render: "⇢ {repo} #{number}".to_string(),
            short: Some("⇢ #{number}".to_string()),
            link: None,
            colour: None,
            drawn_on: DrawnOn::Own,
        };
        assert_eq!(
            b.apply("dunwich/arkham#7", &no_fields()),
            Some("⇢ arkham #7".to_string())
        );
        assert_eq!(
            b.short_for("dunwich/arkham#7", &no_fields()),
            Some("⇢ #7".to_string())
        );
    }

    /// The same rule a `link` follows, for the same reason. `⇢ #{number}`
    /// with no number is `⇢ #{number}` on the row, and a reader who met that
    /// where a reference belongs has been told nothing and shown a template.
    #[test]
    fn a_short_form_missing_one_of_its_captures_is_no_short_form_at_all() {
        let b = Badge {
            when: Default::default(),
            unless: Default::default(),
            key: "metadata.delivery_pr".to_string(),
            match_value: Some(pattern(
                r"(?:(?<owner>[^/]+)/)?(?<repo>[^#]+)#(?<number>[0-9]+)",
            )),
            render: "⇢ {repo} #{number}".to_string(),
            short: Some("⇢ {owner} #{number}".to_string()),
            link: None,
            colour: None,
            drawn_on: DrawnOn::Own,
        };
        assert_eq!(
            b.apply("arkham#12", &no_fields()),
            Some("⇢ arkham #12".to_string())
        );
        assert_eq!(b.short_for("arkham#12", &no_fields()), None);
        assert_eq!(
            b.short_for("dunwich/arkham#12", &no_fields()),
            Some("⇢ dunwich #12".to_string())
        );
    }

    #[test]
    fn a_badge_whose_config_names_no_short_form_has_none() {
        let b = Badge {
            when: Default::default(),
            unless: Default::default(),
            key: "metadata.delivery_pr".to_string(),
            match_value: None,
            render: "⇢ {}".to_string(),
            short: None,
            link: None,
            colour: None,
            drawn_on: DrawnOn::Own,
        };
        assert_eq!(b.short_for("dunwich/arkham#7", &no_fields()), None);
    }

    /// A badge that does not apply to the value says nothing at either
    /// length: the short form is a second way to say this badge, not a badge
    /// of its own.
    #[test]
    fn a_badge_that_does_not_apply_has_no_short_form_either() {
        let b = Badge {
            when: Default::default(),
            unless: Default::default(),
            key: "metadata.blocked_on".to_string(),
            match_value: Some(pattern("human")),
            render: "⏸ waiting".to_string(),
            short: Some("⏸".to_string()),
            link: None,
            colour: None,
            drawn_on: DrawnOn::Own,
        };
        assert_eq!(b.short_for("human", &no_fields()), Some("⏸".to_string()));
        assert_eq!(b.short_for("dependency", &no_fields()), None);
    }

    #[test]
    fn a_badges_short_form_is_read_out_of_the_config() {
        let cfg = Config::from_toml(&format!(
            r#"{ONE_PROJECT}
[[badges]]
key    = "metadata.delivery_pr"
match  = "(?<owner>[^/]+)/(?<repo>[^#]+)#(?<number>[0-9]+)"
render = "⇢ {{repo}} #{{number}}"
short  = "⇢ #{{number}}"
"#
        ))
        .expect("the config reads");

        assert_eq!(
            cfg.badges[0].short_for("dunwich/arkham#7", &no_fields()),
            Some("⇢ #7".to_string())
        );
    }

    #[test]
    fn a_badges_link_is_read_out_of_the_config() {
        let cfg = Config::from_toml(&format!(
            r#"{ONE_PROJECT}
[[badges]]
key    = "metadata.delivery_pr"
match  = "(?<owner>[^/]+)/(?<repo>[^#]+)#(?<number>[0-9]+)"
render = "⇢ #{{number}}"
link   = "https://forge.invalid/{{owner}}/{{repo}}/pull/{{number}}"
"#
        ))
        .expect("the config reads");

        assert_eq!(
            cfg.badges[0].link_for("dunwich/arkham#7", &no_fields()),
            Some("https://forge.invalid/dunwich/arkham/pull/7".to_string())
        );
    }

    /// The config is refused whole, which is what leaves the one in force
    /// standing and puts the reason at the foot of the screen.
    #[test]
    fn a_match_that_does_not_parse_refuses_the_config() {
        let err = Config::from_toml(&format!(
            r#"{ONE_PROJECT}
[[badges]]
key    = "metadata.blocked_on"
match  = "(unclosed"
render = "⏸ waiting"
"#
        ))
        .unwrap_err();
        assert!(err.to_string().contains("(unclosed"), "got: {err}");
    }

    #[test]
    fn a_badge_may_name_the_colour_the_row_draws_its_status_in() {
        let cfg = Config::from_toml(&format!(
            r#"{ONE_PROJECT}
[[badges]]
key    = "metadata.jira"
render = "{{}}"
colour = "status"
"#
        ))
        .expect("the config reads");

        assert_eq!(cfg.badges[0].colour, Some(Colour::Status));
    }

    /// Read through the config rather than off the `Slot` variants, because
    /// the name a reader writes is what `serde`'s renaming makes of the
    /// variant and a test over the variants would not see that.
    #[test]
    fn a_badge_may_name_any_slot_of_the_palette() {
        for (written, slot) in [
            ("agent", Slot::Agent),
            ("attention", Slot::Attention),
            ("identity", Slot::Identity),
            ("status_blocked", Slot::StatusBlocked),
            ("tier_finished", Slot::TierFinished),
            ("quiet", Slot::Quiet),
            ("code", Slot::Code),
            ("heading", Slot::Heading),
            ("link", Slot::Link),
        ] {
            let cfg = Config::from_toml(&format!(
                r#"{ONE_PROJECT}
[[badges]]
key    = "metadata.jira"
render = "{{}}"
colour = "{written}"
"#
            ))
            .unwrap_or_else(|err| panic!("{written:?} is a slot of the palette: {err}"));

            assert_eq!(cfg.badges[0].colour, Some(Colour::Slot(slot)));
        }
    }

    /// Every form `Color` reads, so a reader who knows one of them is not
    /// turned away for having picked the wrong one.
    #[test]
    fn a_badge_may_name_an_absolute_colour() {
        for (written, colour) in [
            ("#c71585", Color::Rgb(199, 21, 133)),
            ("red", Color::Red),
            ("light-blue", Color::LightBlue),
            ("12", Color::Indexed(12)),
        ] {
            let cfg = Config::from_toml(&format!(
                r#"{ONE_PROJECT}
[[badges]]
key    = "metadata.jira"
render = "{{}}"
colour = "{written}"
"#
            ))
            .unwrap_or_else(|err| panic!("{written:?} is a colour: {err}"));

            assert_eq!(cfg.badges[0].colour, Some(Colour::Absolute(colour)));
        }
    }

    /// `--snapshot-json` is read beside the config that produced it, so a
    /// colour leaves as the name that would bring it back. Both halves are
    /// written by hand here, which is what makes the round trip worth
    /// asserting.
    #[test]
    fn a_colour_is_written_back_as_a_name_that_reads_again() {
        for colour in [
            Colour::Status,
            Colour::Slot(Slot::TierStaffed),
            Colour::Absolute(Color::Rgb(199, 21, 133)),
            Colour::Absolute(Color::Indexed(12)),
            Colour::Absolute(Color::Red),
        ] {
            let written = serde_json::to_string(&colour).expect("a colour serialises");
            assert_eq!(
                serde_json::from_str::<Colour>(&written).expect("and reads again"),
                colour,
                "went out as {written}"
            );
        }
    }

    /// A colour the palette does not have is refused the way an unparseable
    /// pattern is: the config is turned down whole, and the name the reader
    /// wrote is in the reason so they can find it in their file.
    #[test]
    fn a_colour_the_palette_does_not_have_refuses_the_config() {
        let err = Config::from_toml(&format!(
            r#"{ONE_PROJECT}
[[badges]]
key    = "metadata.jira"
render = "{{}}"
colour = "chartreuse"
"#
        ))
        .unwrap_err();

        assert!(err.to_string().contains("chartreuse"), "got: {err}");
    }

    #[test]
    fn a_badge_names_the_rows_it_is_drawn_on_and_is_kept_to_its_own_by_default() {
        for (written, drawn_on) in [
            ("", DrawnOn::Own),
            ("drawn_on = \"own\"", DrawnOn::Own),
            ("drawn_on = \"blocked\"", DrawnOn::Blocked),
        ] {
            let cfg = Config::from_toml(&format!(
                r#"{ONE_PROJECT}
[[badges]]
key    = "metadata.repo"
render = "{{}}"
{written}
"#
            ))
            .unwrap_or_else(|err| panic!("{written:?} reads: {err}"));

            assert_eq!(cfg.badges[0].drawn_on, drawn_on, "{written:?}");
        }
    }

    #[test]
    fn rows_a_badge_cannot_be_drawn_on_refuse_the_config() {
        let err = Config::from_toml(&format!(
            r#"{ONE_PROJECT}
[[badges]]
key      = "metadata.repo"
render   = "{{}}"
drawn_on = "blockers"
"#
        ))
        .unwrap_err();

        assert!(err.to_string().contains("blockers"), "got: {err}");
    }

    /// The working trees a project occupies are git's answer about a
    /// repository, so a config file cannot write them. It is now told so:
    /// the line was dropped in silence while unknown fields were, and a
    /// reader whose hand-written directory never arrives has no way to find
    /// out that the key was never theirs to set.
    #[test]
    fn a_config_cannot_write_the_worktrees_a_project_occupies() {
        let err = Config::from_toml(
            r#"
[[projects]]
name = "kadath"
path = "/home/user/dev/kadath"
worktrees = ["/home/user/anywhere-at-all"]
"#,
        )
        .unwrap_err()
        .to_string();

        assert!(err.contains("worktrees"), "got: {err}");
    }

    #[test]
    fn a_project_on_a_server_names_the_repository_its_gates_wait_in() {
        for (written, repo) in [
            ("dunwich/arkham", "dunwich/arkham"),
            ("ghe.example/dunwich/arkham", "ghe.example/dunwich/arkham"),
        ] {
            let cfg = Config::from_toml(&format!(
                r#"
[dolt]
host = "dolt.example"
port = 3306
user = "reader"

[[projects]]
name     = "kadath"
database = "kadath"
repo     = "{written}"
"#
            ))
            .unwrap_or_else(|err| panic!("{written:?} reads: {err}"));

            assert_eq!(cfg.projects[0].repo.as_deref(), Some(repo));
        }
    }

    #[test]
    fn a_repository_that_is_not_owner_and_name_refuses_the_config() {
        for written in ["arkham", "", "a/b/c/d", "dunwich/"] {
            let err = Config::from_toml(&format!(
                r#"{ONE_PROJECT}repo = "{written}"
"#
            ))
            .unwrap_err()
            .to_string();

            assert!(
                err.contains("kadath") && err.contains("OWNER/REPO"),
                "{written:?} got: {err}"
            );
        }
    }
}
