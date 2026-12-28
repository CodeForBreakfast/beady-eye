//! `bdi`'s own words for what the model found.
//!
//! Every phrase here is written by `bdi`. Nothing bd or herdr wrote reaches
//! the screen: a failure is classified at the collector's boundary and the
//! text that classified it is dropped there, so a phrase is handed the reason
//! and never the tool's account of it.
//!
//! The exceptions are deliberate and none of them is error text: herdr's own
//! agent states; a status or state neither project's vocabulary covers; and
//! what a pane says of itself, where that is the only thing on the screen
//! that can settle the finding. The last two are quoted, so they read as
//! somebody else's words rather than as `bdi`'s.

use std::time::Duration;

use chrono::{DateTime, FixedOffset, TimeDelta, Utc};

use crate::collect::run::{FailureKind, RunFailure};
use crate::model::anomaly::Anomaly;
use crate::model::badges::Undrawn;
use crate::model::join::{BeadKey, Conflict, JoinSource};
use crate::model::snapshot::{FailedProject, TrackerFailure};
use crate::model::tree::Unreachable;
use crate::model::types::{PaneKey, PaneStatus, Status};
use crate::model::watching::WatchingAgent;
use crate::view::a2ui::{NotEntered, Refusal};
use crate::view::fitted::CUT;
use crate::view::forest::Spine;
use crate::view::lines::Section;
use crate::view::row::WARNING;
use crate::view::show::{Prose, Ties};
use crate::view::{Freshness, Mark, Notice, Said, Write};

/// The oldest bd whose command line `bdi` runs, as README states it. A
/// literal rather than a `const` so the phrase naming it stays a
/// `&'static str`, which is the guarantee that nothing a tool wrote is in it.
macro_rules! bd_floor {
    () => {
        "1.1.0"
    };
}

/// Why a tracker could not be read, the bd command line it failed on, and
/// what else the failure knows.
///
/// `Parse` adds the parser's account of `bdi`'s own structs, which is how a
/// reader gets from this line to the row that broke the read. A failure
/// `bdi` cannot place adds what bd said, and a bd that never started adds
/// the operating system's error, each with the password already taken out.
/// That is all their reader has to go on. Every other failure adds nothing
/// to `redacted` but its command line.
pub fn tracker_failure(failure: &TrackerFailure) -> String {
    let (command, why) = match failure {
        TrackerFailure::NoEnvironment { error } => (None, error.as_deref()),
        TrackerFailure::NoCredential | TrackerFailure::StillReading => (None, None),
        TrackerFailure::Auth { command }
        | TrackerFailure::NotInstalled { command }
        | TrackerFailure::UnknownFlag { command } => (command.as_deref(), None),
        TrackerFailure::Unavailable {
            command, said: why, ..
        }
        | TrackerFailure::Unstartable {
            command,
            error: why,
        }
        | TrackerFailure::InstalledUnstartable {
            command,
            error: why,
        } => (command.as_deref(), why.as_deref()),
        TrackerFailure::Parse(unreadable) => (
            Some(unreadable.read.as_str()),
            Some(unreadable.cause.as_str()),
        ),
    };
    // A part left empty is a failure built without it, which nothing in
    // `bdi` does but a failure built by hand.
    let mut said = vec![redacted(failure).to_string()];
    if let Some(command) = command.filter(|command| !command.is_empty()) {
        said.push(format!("bd {command}"));
    }
    if let Some(why) = why.map(one_line).filter(|why| !why.is_empty()) {
        said.push(why);
    }
    said.join(" · ")
}

/// `said` with its lines run together, as a terminal row and a log line
/// each need it.
fn one_line(said: &str) -> String {
    said.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// What the watcher logs when `project`'s tracker stops answering, fails
/// another way, or answers again.
pub fn tracker_reached(project: &str, failure: Option<&TrackerFailure>) -> String {
    let project = spelled_out(project);
    match failure {
        Some(failure) => format!("{project}: {}", tracker_failure(failure)),
        None => format!("{project}: the tracker answers again"),
    }
}

/// What a run that prints a document says beside it of the `projects` it
/// names as behind their journals.
pub fn behind_the_journal(projects: &[String]) -> String {
    format!(
        "the watcher has not read the latest writes to {}, so what is said of {} may be out of date",
        spelled_out(&projects.join(", ")),
        if projects.len() == 1 { "it" } else { "them" }
    )
}

/// `line` with each control character written as its escape. A name from
/// config and an id, repo or await id a tracker's writers chose, printed raw,
/// could move the terminal or start a log line of its own.
pub fn spelled_out(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for glyph in line.chars() {
        if glyph.is_control() {
            out.extend(glyph.escape_default());
        } else {
            out.push(glyph);
        }
    }
    out
}

/// The sentence every failure gets, and the whole of what a failure says
/// beside its command line, unless it is a parse failure, an unplaced one
/// or a bd that never started.
///
/// `&'static str` is the guarantee: a phrase that cannot hold a `String`
/// cannot hold anything a tool wrote, and bd names the database and the SQL
/// user on stderr whenever it refuses a credential.
fn redacted(failure: &TrackerFailure) -> &'static str {
    match failure {
        TrackerFailure::NoEnvironment { .. } => concat!(
            "could not set up this project's environment · ",
            "nothing was read"
        ),
        TrackerFailure::NoCredential => concat!(
            "this project's credential command failed · ",
            "nothing was read"
        ),
        TrackerFailure::StillReading => "the watcher is still reading the tracker",
        TrackerFailure::Auth { .. } => "the tracker rejected the credential",
        TrackerFailure::Unavailable {
            said: Some(_),
            unanswered: false,
            ..
        } => "bd failed for a reason bdi cannot place",
        TrackerFailure::Unavailable { .. } => "the tracker did not answer",
        TrackerFailure::NotInstalled { .. } => "bd is not installed",
        TrackerFailure::Unstartable { .. } => "bd could not be started",
        TrackerFailure::InstalledUnstartable { .. } => "bd is installed but could not be started",
        TrackerFailure::Parse(_) => "bdi could not understand bd's answer",
        TrackerFailure::UnknownFlag { .. } => concat!(
            "bd rejected a flag bdi uses · bdi needs bd ",
            bd_floor!(),
            " or newer"
        ),
    }
}

/// A fact about the whole view, said at the foot of the screen.
///
/// Each of these is written so a reader can tell what it costs them: what
/// they can no longer see, or how stale what they are looking at may be.
pub fn notice(notice: &Notice) -> String {
    match notice {
        Notice::AgentsUnknown => "no herdr session · agents are not shown".to_string(),
        Notice::SessionUnanswered(session) => {
            format!("herdr session {session} did not answer · its agents are not shown")
        }
        Notice::NoInboundChannel => {
            "bdi cannot hear about changes · every project is polled instead".to_string()
        }
        Notice::AnotherBdiHadTheInboundChannel => {
            "another bdi is already watching for changes · every project is polled instead"
                .to_string()
        }
        Notice::ConfigWouldNotReload => {
            "the edited config has an error · still using the previous one".to_string()
        }
        Notice::ProjectNamedWithoutGit => {
            "git could not be run · project name guessed from its directory · set BDI_PROJECT"
                .to_string()
        }
        Notice::UnansweredByTheWatcher(projects) => {
            let them = if projects.len() == 1 { "it" } else { "them" };
            format!(
                "the watcher does not answer for {} · bdi reads {them} itself",
                projects.join(", ")
            )
        }
        Notice::WatcherDown => {
            "the watcher is down · bdi reads for itself once it has been gone a minute".to_string()
        }
        Notice::ReportsNotTaken(why) => {
            format!("bdi cannot take reports of changes · {why} · it keeps trying")
        }
    }
}

/// The same fact in the fewest words that still carry it, for a foot with no
/// room to say it in full.
///
/// The narrowest supported screen is forty columns and neither full phrase
/// fits in one on its own, so a foot without these has nothing to fall back
/// to but a cut — and a cut takes the end, which is where both phrases keep
/// what the fact costs the reader.
pub fn brief_notice(notice: &Notice) -> String {
    match notice {
        Notice::AgentsUnknown => "agents unknown".to_string(),
        // The session's name is what survives the cut: which session's
        // agents are unknown is the whole of what the reader can act on.
        Notice::SessionUnanswered(session) => format!("{session} not answering"),
        Notice::NoInboundChannel => "polling for changes".to_string(),
        // The cause is what survives the cut, not the cost. A reader who
        // keeps only *polled* has what the notice this one replaced already
        // gave them, and still nothing to do about it.
        Notice::AnotherBdiHadTheInboundChannel => "another bdi running".to_string(),
        // What survives the cut is that the edit did not take, because that
        // is the half the reader cannot see: their editor is still showing
        // them the text they wrote.
        Notice::ConfigWouldNotReload => "config not reloaded".to_string(),
        // The remedy survives the cut, with only enough of the fact to say
        // what it is for. What the reader loses — a name that is a guess —
        // is not something they can act on; the variable that settles it is.
        Notice::ProjectNamedWithoutGit => "name guessed · set BDI_PROJECT".to_string(),
        // The names survive the cut, because which projects are read here is
        // what points the reader at the config that differs.
        Notice::UnansweredByTheWatcher(projects) => {
            format!("reading {} itself", projects.join(", "))
        }
        Notice::WatcherDown => "watcher down".to_string(),
        // What survives the cut is that changes are not reaching the view.
        // Why is in the full phrase, and too long to keep here.
        Notice::ReportsNotTaken(_) => "reports not taken".to_string(),
    }
}

/// How long one frame of the collecting mark is on the screen.
///
/// Public because it is how often the mark turns, which is something about
/// `bdi` that a caller driving the binary can otherwise only find out by
/// watching. The screen can redraw sooner — an age beside the mark expires
/// on a clock of its own — but never later while a collection runs.
pub const FRAME: Duration = Duration::from_millis(80);

/// The same length in the unit the clock arithmetic counts in, derived rather
/// than written out again: a mark that turned on one length and expired on
/// another would fall a little further behind every frame.
const FRAME_MS: i64 = FRAME.as_millis() as i64;

/// The frames the collecting mark turns through.
const TURNING: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// The mark a project wears when the last collection read every root of it.
///
/// As quiet as a glyph gets: it holds the column the turning mark turns in,
/// and says the collection came back whole. A project where nothing is wrong
/// should not be drawing the eye.
const READ: &str = "✓";

/// The mark a project wears when the last collection met a root it could not
/// read. `bdi`'s own word for something to look at, which this is: the rows
/// under the name are short of that root's.
const REFUSED: &str = "⚠";

/// The mark a project wears when nothing has vouched for its rows for longer
/// than it may go. A question, because that is what the rows now are: they
/// may be current, and nothing is saying so.
const LAPSED: &str = "?";

/// The mark a project wears when the read of it has stopped getting
/// anywhere.
///
/// The turning mark held still. It is where the frames were and made of the
/// same dots, so a reader who has been watching one turn sees it stop rather
/// than sees a different thing appear — which is the fact: the read has not
/// been given up and is no longer getting anywhere.
const UNANSWERED: &str = "⠿";

/// The mark beside a project's name: how far the read of it has turned, or
/// how the last one went.
///
/// One column in every state, so the cell does not change width for a
/// collection starting or ending. It changing shape rather than content was
/// the whole of what made it jump.
pub fn mark(freshness: Freshness, now: DateTime<Utc>) -> &'static str {
    match freshness.mark {
        Mark::Collecting => turning(now),
        Mark::Unanswered => UNANSWERED,
        Mark::Read => READ,
        Mark::Refused => REFUSED,
        Mark::Lapsed => LAPSED,
    }
}

/// How long ago a project's rows were read, said beside its name.
///
/// A duration rather than a time of day. The reader's question is how stale
/// the rows in front of them are, and a clock makes them subtract one time
/// from another to answer it.
///
/// Said while a collection runs as well as at rest. The rows on the screen
/// during a collection are the previous collection's rows, and this is the
/// only thing that says so — a cell that gave it up for the mark left a
/// reader watching a mark turn over rows of unknown age.
///
/// Nothing at all before the first collection of a project comes back: there
/// is no read to date the rows to, and no rows either.
pub fn last_read(freshness: Freshness, now: DateTime<Utc>) -> Option<String> {
    freshness.read_at.map(|at| format!("{} ago", age(now - at)))
}

/// What a page's mark for a project being read says to a reader who hears
/// the page rather than sees it.
pub fn being_read() -> &'static str {
    "being read"
}

/// What a page's mark for a project whose read has gone unanswered says to
/// a reader who hears the page rather than sees it.
pub fn not_answering() -> &'static str {
    "not answering"
}

/// What a page says before when a project's rows were read.
pub fn read() -> &'static str {
    "read"
}

/// When an instant was, as a time of day at `offset`, for a page whose
/// browser runs no script to say how long ago. It names the day too where
/// that is not the day of `now`. It holds for as long as the page is open,
/// and a page redrawn later the same day says it the same way.
pub fn at_time_of_day(at: DateTime<Utc>, offset: FixedOffset, now: DateTime<Utc>) -> String {
    let at = at.with_timezone(&offset);
    let format = if at.date_naive() == now.with_timezone(&offset).date_naive() {
        "at %H:%M"
    } else {
        "at %H:%M on %-d %b"
    };
    at.format(format).to_string()
}

/// The whole of an instant at `offset`, to the second and with its zone.
pub fn instant_in_full(at: DateTime<Utc>, offset: FixedOffset) -> String {
    at.with_timezone(&offset)
        .format("%H:%M:%S %:z on %-d %B %Y")
        .to_string()
}

/// Which frame the collecting mark is on at this instant.
///
/// Taken from the clock rather than counted, so every redraw inside one
/// collection agrees about which frame it is. A keystroke redraws the screen
/// too, and a counter the redraw advanced would make the mark jump forward
/// for a key that has nothing to do with the collection.
fn turning(now: DateTime<Utc>) -> &'static str {
    let frame = now.timestamp_millis().div_euclid(FRAME_MS);
    TURNING[frame.rem_euclid(TURNING.len() as i64) as usize]
}

/// How long what the cell beside a project's name says goes on being true.
///
/// An age is a duration, so it stops being true with nothing having happened:
/// a line saying `0s ago` is wrong a second later, under a reader who has not
/// touched anything. The clock this replaced was true for as long as it was on
/// the screen, and a screen that never changed by itself needed nothing to
/// redraw it.
///
/// So this is what the loop sleeps until. Both halves are drawn from a clock
/// by dividing it, so both hold until that clock's own next boundary rather
/// than for a whole unit from whenever they were last drawn — a project read
/// four days ago is redrawn when it becomes five, and a keystroke part way
/// through a frame does not leave the mark late for every frame after it.
///
/// The cell says two things at once and holds only as long as the shorter of
/// them: a frame of the turning mark is 80 ms and an age can be a day. A mark
/// at rest is not one of them — it changes when a collection does something
/// and never on its own — so a project nothing is reading holds for its age
/// alone, and one never read and not being read holds for nothing at all.
///
/// A collection that has stopped answering rests too, and that is what takes
/// a hung tracker off the frame clock: its age goes on redrawing on its own
/// schedule, which is once a second under a minute and once a minute after
/// it, rather than 12 times a second for a mark that has stopped moving. A
/// *first* collection that never answers holds for nothing at all, because a
/// still mark over no rows is a cell nothing in it can date. What fires the
/// crossing either way is the turning mark still running up to it.
pub fn holds_for(freshness: Freshness, now: DateTime<Utc>) -> Option<Duration> {
    // The mark's frame is cut from the clock itself, so its boundaries are
    // the clock's.
    let turning = matches!(freshness.mark, Mark::Collecting)
        .then(|| until_the_next(FRAME_MS, now.timestamp_millis()));
    let ageing = freshness.read_at.map(|at| {
        let elapsed = (now - at).num_milliseconds().max(0);
        until_the_next(unit_of(elapsed), elapsed)
    });

    turning.into_iter().chain(ageing).min()
}

/// How long until the age of a read is said in the next unit up, where it
/// takes fewer columns than it did: `59s ago` and then `1m ago`. Nothing for
/// one already said in days, which only gets longer.
pub fn shortens_in(read_at: DateTime<Utc>, now: DateTime<Utc>) -> Option<Duration> {
    let elapsed = (now - read_at).num_milliseconds().max(0);
    [MINUTE, HOUR, DAY]
        .into_iter()
        .find(|unit| elapsed < *unit)
        .map(|unit| Duration::from_millis((unit - elapsed) as u64))
}

const SECOND: i64 = 1_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// The unit `age` says an elapsed time in.
fn unit_of(elapsed: i64) -> i64 {
    match elapsed {
        0..MINUTE => SECOND,
        MINUTE..HOUR => MINUTE,
        HOUR..DAY => HOUR,
        _ => DAY,
    }
}

/// How long until `clock` crosses its next multiple of `unit`.
///
/// Never nothing: a deadline of no time at all would wake the loop, find
/// what is drawn unchanged, and ask for no time again.
fn until_the_next(unit: i64, clock: i64) -> Duration {
    Duration::from_millis((unit - clock.rem_euclid(unit)) as u64)
}

/// How long ago a read was, in the coarsest unit that still says it.
///
/// One unit and no more: the question is how much to trust the rows, and a
/// reader answers it from the order of magnitude. Seconds of precision on an
/// hour-old read is precision about a number nobody is going to act on.
///
/// A read stamped ahead of the frame's own clock reads as this instant rather
/// than as a negative age. Both times come from this process, so a step
/// backwards in the system clock is the only thing that produces one, and
/// `-3s ago` would say the rows arrive in the future.
fn age(since: TimeDelta) -> String {
    let elapsed = since.num_milliseconds().max(0);
    let unit = unit_of(elapsed);
    let said = elapsed / unit;
    match unit {
        SECOND => format!("{said}s"),
        MINUTE => format!("{said}m"),
        HOUR => format!("{said}h"),
        _ => format!("{said}d"),
    }
}

pub fn failed_project(failed: &FailedProject) -> String {
    format!("{}: {}", failed.project, tracker_failure(&failed.tracker))
}

pub fn anomaly(anomaly: &Anomaly) -> String {
    match anomaly {
        Anomaly::OrphanClaim { refused } => format!(
            "claimed · {}",
            refusal(refused.as_ref()).unwrap_or_else(|| "no live pane".to_string())
        ),
        Anomaly::StalePane => "closed · its pane is still open".to_string(),
        Anomaly::StaleClaim { days } => format!("claimed · {}", untouched_for(*days)),
        Anomaly::Unwatched => UNWATCHED.to_string(),
    }
}

const UNWATCHED: &str = "nobody watches it";

/// Every rule that fired on a bead, said as one sentence on a web page's row,
/// where the terminal says each rule apart. `None` where none fired.
///
/// A claim the join refused gives the refusal as its reason, in the
/// terminal's words. One with no reason says what a reader of the page can
/// see, that no agent is on it, where the terminal names the pane.
pub fn flag(anomalies: &[Anomaly]) -> Option<String> {
    if anomalies.contains(&Anomaly::StalePane) {
        return Some("Closed, but its pane is still open".to_string());
    }
    let untouched = anomalies.iter().find_map(|anomaly| match anomaly {
        Anomaly::StaleClaim { days } => Some(untouched_for(*days)),
        _ => None,
    });
    let orphaned = anomalies.iter().find_map(|anomaly| match anomaly {
        Anomaly::OrphanClaim { refused } => {
            Some(refusal(refused.as_ref()).unwrap_or_else(|| "no agent on it".to_string()))
        }
        _ => None,
    });
    let said: Vec<String> = untouched.into_iter().chain(orphaned).collect();
    let claimed = (!said.is_empty()).then(|| format!("Claimed, {}", said.join(", ")));
    if !anomalies.contains(&Anomaly::Unwatched) {
        return claimed;
    }
    Some(match claimed {
        Some(claimed) => format!("{claimed}, and {UNWATCHED}"),
        None => "Nobody watches it".to_string(),
    })
}

fn untouched_for(days: i64) -> String {
    let day = if days == 1 { "day" } else { "days" };
    format!("untouched for {days} {day}")
}

/// Why a claim has no pane, in the words of the disagreement that refused it,
/// where one did.
///
/// The bead's own row is the first place a reader looks, so the reason belongs
/// on it rather than only in the conflicts group at the foot of the forest.
/// Each phrase says what to change: a directory no project covers is a config
/// entry, and a pane several beads name is a key one of them should have
/// cleared.
fn refusal(refused: Option<&Conflict>) -> Option<String> {
    match refused? {
        Conflict::PaneInAnotherProject { pane_project, .. } => Some(format!(
            "its pane is in {}",
            pane_project.as_deref().unwrap_or("no configured project")
        )),
        Conflict::SeveralBeadsNameOnePane { beads, .. } => {
            Some(format!("{} beads claim its pane", beads.len()))
        }
        Conflict::PaneIdInSeveralSessions { sessions, .. } => {
            Some(format!("its pane id is in {} sessions", sessions.len()))
        }
        Conflict::SeveralBeadsNameOneAgentSession { beads, .. } => {
            Some(format!("{} beads claim its agent session", beads.len()))
        }
        Conflict::AgentSessionInSeveralPanes { panes, .. } => {
            Some(format!("its agent session is in {} panes", panes.len()))
        }
        Conflict::PaneHoldsAnotherAgentSession { .. } => {
            Some("its pane holds another agent session".to_string())
        }
        // Neither of these ever gets here. A refusal sends the reader to the
        // disagreement's row to find the pane the claim was for, and these two
        // name no one pane, so `join::resolve` refuses no claim with either.
        Conflict::BeadAndPaneDisagree { .. } | Conflict::SeveralPanesNameOneBead { .. } => None,
    }
}

/// A live agent on a bead, as a web page's row names it in a chip.
pub fn agent_chip() -> &'static str {
    "agent"
}

/// A bead some agent besides the one on its claim watches, as a web page's
/// row names it in a chip where no agent is on the bead itself.
pub fn watched_chip() -> &'static str {
    "watched"
}

pub fn conflict(conflict: &Conflict) -> String {
    match conflict {
        Conflict::BeadAndPaneDisagree {
            bead,
            named_by_bead,
            named_by_pane,
        } => format!(
            "{}: the bead names pane {}, but pane {} claims it",
            bead_key(bead),
            pane_key(named_by_bead),
            pane_key(named_by_pane)
        ),
        Conflict::SeveralPanesNameOneBead { bead, panes } => format!(
            "{}: claimed by {} panes: {} · none is shown on it",
            bead_key(bead),
            panes.len(),
            panes.iter().map(pane_key).collect::<Vec<_>>().join(", ")
        ),
        Conflict::SeveralBeadsNameOnePane {
            pane,
            caption,
            beads,
        } => format!(
            "pane {}{} is claimed by {} beads: {} · none is shown on it",
            pane_key(pane),
            caption.as_deref().map(saying).unwrap_or_default(),
            beads.len(),
            beads.iter().map(bead_key).collect::<Vec<_>>().join(", ")
        ),
        Conflict::PaneInAnotherProject {
            bead,
            pane,
            pane_project,
        } => format!(
            "{}: its pane {} is in {}, not this project",
            bead_key(bead),
            pane_key(pane),
            pane_project.as_deref().unwrap_or("no configured project")
        ),
        Conflict::PaneIdInSeveralSessions {
            bead,
            pane_id,
            sessions,
        } => format!(
            "{}: pane {pane_id} is in {} sessions: {} · cannot tell which is meant",
            bead_key(bead),
            sessions.len(),
            sessions.join(", ")
        ),
        Conflict::SeveralBeadsNameOneAgentSession {
            pane,
            caption,
            beads,
            ..
        } => format!(
            "the agent session in pane {}{} is claimed by {} beads: {} · none is shown on it",
            pane_key(pane),
            caption.as_deref().map(saying).unwrap_or_default(),
            beads.len(),
            beads.iter().map(bead_key).collect::<Vec<_>>().join(", ")
        ),
        Conflict::AgentSessionInSeveralPanes { bead, panes, .. } => format!(
            "{}: its agent session is in {} panes: {} · cannot tell which is meant",
            bead_key(bead),
            panes.len(),
            panes.iter().map(pane_key).collect::<Vec<_>>().join(", ")
        ),
        Conflict::PaneHoldsAnotherAgentSession {
            bead,
            pane,
            agent_session,
            pane_agent_session,
        } => format!(
            "{}: its pane {} holds agent session {pane_agent_session}, not {agent_session}",
            bead_key(bead),
            pane_key(pane),
        ),
    }
}

/// A root that drew no row and whose tracker named no reason. Nothing should
/// reach this, and a root that quietly left the screen would be the one kind
/// of wrong answer `bdi` exists to prevent.
pub fn root_unread() -> &'static str {
    "this tree could not be drawn, for no known reason"
}

/// A root the tracker was asked to draw and holds no bead for. The tracker
/// did nothing wrong, so the phrase sends the reader to what named it.
pub fn root_not_found() -> &'static str {
    "no such bead in this tracker · check the config or command line"
}

/// A bead the forest is rooted at that its tracker held and has since
/// answered without.
pub fn gone() -> &'static str {
    "gone · its tracker no longer holds this bead"
}

/// Why a blocker a bead waits on is not drawn beneath it.
pub fn unreachable(why: &Unreachable) -> String {
    match why {
        Unreachable::NotHeld { projects } => format!("no such bead in {}", projects.join(", ")),
        Unreachable::HeldBySeveral { projects } => format!(
            "{} projects have a bead with this id: {} · cannot tell which is meant",
            projects.len(),
            projects.join(", ")
        ),
        Unreachable::NotRead { projects } => {
            format!("not found · projects not read: {}", projects.join(", "))
        }
        Unreachable::HeldByUnread { project } => format!("in {project}, which was not read"),
        Unreachable::Unconfigured => "not in any configured project".to_string(),
    }
}

/// A run of finished siblings nobody is working, drawn as a count rather
/// than as rows of its own.
pub fn elided(count: usize) -> String {
    let bead = if count == 1 { "bead" } else { "beads" };
    format!("{count} more finished {bead} with no agent")
}

/// The same run as a web page's row says it, by its count alone.
pub fn finished_run(count: usize) -> String {
    format!("{count} finished")
}

/// Work still to do behind a closed line resting shut over it.
///
/// A bead's children here are the work closing it unblocked, so the row above
/// them says done while they are not, and its fraction says the same thing in
/// arithmetic a reader has to do. This says it in words, where the line is
/// shut and the beads are therefore nowhere else on the screen.
pub fn unfinished_beneath(count: usize) -> String {
    let bead = if count == 1 { "bead" } else { "beads" };
    format!("{count} unfinished {bead} beneath this")
}

/// Whether a step the ready list draws above a row would be unblocked once
/// the steps beneath it finish, or how many other unfinished beads it waits
/// on.
pub fn also_waits_on(count: usize) -> String {
    match count {
        0 => "would be unblocked".to_string(),
        count => format!("waits on {count} more"),
    }
}

/// A step the ready list draws a second time in one expansion, whose own
/// steps above are drawn under its first line.
pub fn unblocks_as_above() -> &'static str {
    "unblocks as above"
}

/// The agents at work behind a line resting shut over them.
///
/// Said as a count where the line's own agent is said by name, because the
/// two answer different questions: who is on this bead, and how much is going
/// on out of sight. "beneath" is the word keeping a reader from adding the
/// named one to the number.
///
/// A state cell rather than a note, so it is said in the register the
/// fraction beside it is said in. Drawn out to a sentence it took the title
/// off the row at the widths this is read at.
pub fn agents_beneath(count: usize) -> String {
    format!("{} beneath", agents(count))
}

/// The agents working on a project's beads, said on its line.
pub fn agents(count: usize) -> String {
    let agent = if count == 1 { "agent" } else { "agents" };
    format!("{count} {agent}")
}

/// The beads behind a line resting shut over them that want looking at.
///
/// Beads rather than rules fired, which is what the number counts and what a
/// reader opening the fold would find rows of. What is wrong with them is on
/// their own rows and not summarised here — the count's whole job is to say
/// that opening this is worth it.
pub fn anomalies_beneath(count: usize) -> String {
    let bead = if count == 1 { "bead" } else { "beads" };
    format!("{count} {bead} to check")
}

/// The beads to check where a narrow window has room only for their count.
pub fn anomalies_beneath_briefly(count: usize) -> String {
    format!("{WARNING} {count}")
}

/// The beads with an anomaly that the ready list covers, whose rows saying
/// what is wrong are the forest's.
pub fn to_check_in_the_forest(count: usize) -> String {
    format!("{} in the forest", anomalies_beneath(count))
}

/// The list of the beads with an anomaly, as a web page's menu names it.
pub fn to_check() -> &'static str {
    "To check"
}

/// How much of a project's trees is left, said in a web page's project
/// heading beside a bar filled by the share that is done.
pub fn left_of(left: usize, total: usize) -> String {
    format!("{left} left of {total}")
}

/// The projects counted on the one line a web page's list across projects
/// folds their headings into.
pub fn projects(count: usize) -> String {
    let project = if count == 1 { "project" } else { "projects" };
    format!("{count} {project}")
}

/// The list of the beads in `project` not yet finished, as a web page names it.
pub fn left_to_do(project: &str) -> String {
    format!("{project}, left to do")
}

/// The roots the ready list covers whose tracker gave no rows for them, so
/// the beads beneath them are missing from it.
pub fn unread_trees(count: usize) -> String {
    let tree = if count == 1 { "tree" } else { "trees" };
    format!("{count} {tree} could not be read")
}

/// The heading over one of a list's sections, with how many beads it holds.
/// A view's heading is the name the config gave it, saying when only its
/// ready beads are listed. The beads to check and the beads left to do name
/// the one project they are kept to.
pub fn section(section: &Section, count: usize) -> String {
    let heading = match section {
        Section::Ready => "Ready",
        Section::InProgress => "In progress",
        Section::View { name, ready: false } => name,
        Section::View { name, ready: true } => return format!("{name} · ready · {count}"),
        Section::ToCheck { project: None } => to_check(),
        Section::ToCheck {
            project: Some(project),
        } => return format!("{} in {project} · {count}", to_check()),
        Section::LeftToDo { project } => return format!("{} · {count}", left_to_do(project)),
    };
    format!("{heading} · {count}")
}

/// Projects whose tracker could not be read at all, so they have no root to
/// hang anything on.
pub fn failed_projects(count: usize) -> String {
    let project = if count == 1 { "project" } else { "projects" };
    format!("{count} {project} could not be read")
}

/// Beads and panes that name each other in ways that cannot all be true.
pub fn conflicts(count: usize) -> String {
    let claim = if count == 1 { "claim" } else { "claims" };
    format!("{count} conflicting {claim}")
}

/// Trees the live-agent filter is holding back, and how many of those carry
/// findings that are therefore not on screen.
///
/// A group that said only how many trees it hides would read as "nothing to
/// see here" while hiding broken ones. The findings stay hidden — the user
/// asked for that — but the group admits they exist.
pub fn hidden_trees(count: usize, with_findings: usize) -> String {
    let tree = if count == 1 { "tree" } else { "trees" };
    let hidden = format!("{count} {tree} with no live agent");
    if with_findings == 0 {
        return hidden;
    }
    format!("{hidden} · {with_findings} with findings")
}

/// The one project a run reads because `bdi` was started in it. Scoping by
/// `--project` is silent because the reader typed it; a scope the reader got
/// by launching somewhere is said, because a reader who sees one project
/// could think the others vanished.
pub fn scoped_by_the_directory(project: &str) -> String {
    format!("reading {project}, where bdi was started")
}

/// Which rule opens the spine.
pub fn spine(spine: Spine) -> &'static str {
    match spine {
        Spine::EveryCopy => "opening every copy of each bead",
        Spine::FirstReached => "opening the first copy of each bead",
        Spine::Shallowest => "opening the shallowest copy of each bead",
        Spine::ParentChild => "opening each bead under its own parent",
        Spine::Deepest => "opening the deepest copy of each bead",
    }
}

/// That the forest is drawn from the beads the reader focused, with the rest
/// behind a line in each project.
pub fn focused() -> &'static str {
    "showing focused beads"
}

/// How to see the projects a scope the directory chose left out.
pub fn all_projects_reads_the_rest() -> &'static str {
    "--all-projects reads every project"
}

/// What a pane reported about itself, for a row no bead's row speaks for:
/// the `display_agent` the agent in it stamped, then its caption. herdr's
/// order, and the row's own `·` between them, because both are free text.
/// A half the pane did not report takes its separator with it.
pub fn pane_report(display_agent: Option<&str>, caption: Option<&str>) -> Option<String> {
    let said: Vec<&str> = display_agent.into_iter().chain(caption).collect();
    if said.is_empty() {
        return None;
    }
    Some(said.join(" · "))
}

/// An agent watching a bead, named by what herdr reports of its pane, or by
/// herdr's name for the agent where the pane reports nothing.
pub fn watched_by(agent: &WatchingAgent) -> String {
    format!("watched by {}", watcher(agent))
}

/// An agent watching a bead as [`watched_by`] names it, for a page that
/// says who watches under a label of its own.
pub fn watcher(agent: &WatchingAgent) -> String {
    pane_report(agent.display_agent.as_deref(), agent.caption.as_deref())
        .unwrap_or_else(|| agent.agent.clone())
}

/// The agents watching a bead that a web page cannot name, after those it
/// names, or alone where it names none.
pub fn unnamed_watchers(count: usize, after_named: bool) -> String {
    if after_named {
        let agent = if count == 1 { "agent" } else { "agents" };
        format!("{count} more {agent}")
    } else {
        agents(count)
    }
}

/// The agents watching a bead whose agent sessions herdr reports in no live
/// pane, so there is nothing of them to name.
pub fn watched_unreported(count: usize) -> String {
    let agent = if count == 1 { "agent" } else { "agents" };
    format!("watched by {count} {agent} herdr reports in no pane")
}

/// That nothing could say who watches a bead: no watcher answers for its
/// project.
pub fn watches_unknown() -> &'static str {
    "who watches it is unknown"
}

/// An unattributed pane a claim named and the join would not honour, said on
/// the pane's own row.
///
/// Where a reader decides whether a seat registered is at the pane, and a
/// pane nothing claims and a pane whose claim was refused are opposites that
/// read alike there. Which disagreement it was is said in full among the
/// conflicts; this says only that there was one, because a row that re-told
/// it would spend the width the directory is drawn in.
///
/// One sentence covers both directions of the join deliberately. A bead
/// naming this pane and this pane naming a bead are the same fact to a
/// reader here: something claimed it and `bdi` said no.
pub fn claim_refused() -> &'static str {
    "a claim on this pane was refused"
}

/// Live panes that resolved to no bead.
pub fn unattributed(count: usize) -> String {
    let pane = if count == 1 { "pane" } else { "panes" };
    format!("{count} unclaimed {pane}")
}

/// Live panes working somewhere `bdi` was never told about. The finding is
/// about the configuration rather than the pane, so the sentence is too, and
/// each directory below it is the one a `[[projects]]` entry would name.
pub fn unconfigured(count: usize) -> String {
    if count == 1 {
        return "1 pane working outside every configured project".to_string();
    }
    format!("{count} panes working outside every configured project")
}

/// Beads naming something they depend on that this tree does not hold. One
/// left with nowhere else to sit hangs off the root.
pub fn orphaned_dependency(count: usize) -> String {
    if count == 1 {
        return "1 bead depends on a bead not in this tree".to_string();
    }
    format!("{count} beads depend on beads not in this tree")
}

/// Beads whose own descendants lead back to them, each drawn where the loop
/// was cut.
pub fn cycle(count: usize) -> String {
    let bead = if count == 1 { "bead" } else { "beads" };
    format!("{count} {bead} in a dependency loop")
}

/// Why the whole forest is empty. `bd` is asked for unfinished work and
/// every root is climbed from what it names, so nothing unfinished anywhere
/// is the only thing that leaves no root to draw — a tracker that refused is
/// a failed project or an unreadable tree, and either draws a line of its
/// own. The clause after the separator is the point: it says the trackers
/// answered, which is what a reader must not mistake a blank screen for.
pub fn no_roots() -> &'static str {
    "no unfinished work · every tracker was read"
}

/// Why the tail is showing no pane, where the selection points at none.
///
/// The band under the forest is reserved whether or not there is a pane to
/// fill it, and a band left blank reads as a pane with nothing to say rather
/// than as no pane at all. So each of these is said out loud.
pub fn no_bead_to_tail() -> &'static str {
    "no pane · select a bead to see what is on it"
}

pub fn no_agent_to_tail() -> &'static str {
    "no pane · nobody is working this bead"
}

pub fn no_session_to_tail() -> &'static str {
    "no herdr session · no pane to show"
}

/// That nothing on this machine provides agents at all, which is the ordinary
/// state of a run with a tracker and nothing else.
///
/// It names no program, because the reader has never installed one and a name
/// they do not recognise would read as something broken. What it says instead
/// is what the run is, which is a whole answer rather than a loss.
pub fn no_provider_to_tail() -> &'static str {
    "no agents to show · reading beads only"
}

/// A claimed bead's agent, on a bead's page that nothing provides agents
/// for. The bead may well have one, so this says what the page did not look
/// at rather than that nobody is there.
pub fn agent_unknown() -> &'static str {
    "unknown · reading beads only"
}

/// That the pane the selection points at is being read and has not answered
/// yet. The rule above the band names the pane already, so what is left to
/// say is that `bdi` is waiting rather than that the pane is quiet.
pub fn pane_being_read() -> &'static str {
    "reading that pane"
}

/// Why the pane the selection points at could not be read. A pane that went
/// away between one poll and the next is the ordinary one of these: an agent
/// finishing is not a fault.
pub fn pane_unreadable(kind: FailureKind) -> &'static str {
    match kind {
        FailureKind::Gone => "that pane has gone",
        FailureKind::Busy => "that pane is too busy to be read",
        FailureKind::Auth
        | FailureKind::Unavailable
        | FailureKind::NotInstalled
        | FailureKind::Unstartable
        | FailureKind::InstalledUnstartable
        | FailureKind::Parse
        | FailureKind::Unsupported
        | FailureKind::UnknownFlag
        | FailureKind::Pruned(_)
        | FailureKind::RateLimited
        | FailureKind::NoWindow
        | FailureKind::NoPane => "that pane could not be read",
    }
}

/// Why a pane was not brought to the front.
fn not_focused(why: &RunFailure) -> String {
    match why.kind {
        FailureKind::Gone => "the pane has gone".to_string(),
        FailureKind::NoWindow => "the herdr app's window is closed".to_string(),
        FailureKind::NoPane => "no pane in the herdr app shows it".to_string(),
        FailureKind::NotInstalled => format!("{} is not installed", why.program),
        FailureKind::Busy
        | FailureKind::Auth
        | FailureKind::Unavailable
        | FailureKind::Unstartable
        | FailureKind::InstalledUnstartable
        | FailureKind::Parse
        | FailureKind::Unsupported
        | FailureKind::UnknownFlag
        | FailureKind::Pruned(_)
        | FailureKind::RateLimited => format!("asking {} failed", why.program),
    }
}

/// What an agent was resolved by, where that is worth saying: an agent the
/// bead named is confirmed, one a pane's free text named is not.
pub fn join_caveat(source: JoinSource) -> Option<&'static str> {
    match source {
        JoinSource::AgentSession | JoinSource::AgentPane => None,
        JoinSource::DisplayAgent => Some("inferred, not confirmed"),
    }
}

/// What the reader's last keystroke came to. Said at the foot, where a reader
/// whose key changed nothing else on the screen looks to learn that it fired.
///
/// A search says where it went and how many matched, on every landing.
///
/// It used to say nothing when it landed cleanly, because the selection had
/// moved to the bead and that was the whole answer. A search takes part of an
/// id or part of a title now, so the reader has typed a fragment rather than
/// a name and the row cannot answer them: the id on it is the *shortened*
/// one, and no row can say that eleven others matched.
pub fn said(said: &Said) -> String {
    match said {
        Said::Copied(id) => format!("copied {id}"),
        Said::NothingMatched(sought) => {
            format!("nothing matches \"{sought}\"")
        }
        Said::Matched { key, of: 1, .. } => format!("{} · the only match", bead_key(key)),
        Said::Matched { key, at, of } => format!("{} · match {at} of {of}", bead_key(key)),
        Said::Writing { bead, write } => format!("{} · {}", bead_key(bead), under_way(*write)),
        Said::Written { bead, write } => format!("{} · {}", bead_key(bead), done(*write)),
        Said::NotWritten { bead, write, why } => {
            format!("{} · not {}: {why}", bead_key(bead), done(*write))
        }
        Said::Opening(url) => format!("opening {url}"),
        Said::NotOpened { url, why } => format!("not opened {url}: {why}"),
        Said::NotEntered(why) => format!("not entered: {why}"),
        Said::CommentsNotRead(bead) => {
            format!("{} · its comments could not be read", bead_key(bead))
        }
        Said::NotFocused { pane, why } => format!(
            "{} · not brought to the front: {}",
            pane_key(pane),
            not_focused(why)
        ),
    }
}

/// What a write did to a bead, in beads' own words for it.
pub fn done(write: Write) -> &'static str {
    match write {
        Write::Comment => "commented on",
        Write::Close => "closed",
        Write::Reopen => "reopened",
        Write::Respond => "responded to",
        Write::Dismiss => "dismissed",
        Write::Defer => "deferred",
        Write::Release => "released",
        Write::Priority => "given its priority",
    }
}

/// A write bd has yet to answer.
pub fn under_way(write: Write) -> String {
    let doing = match write {
        Write::Comment => "commenting",
        Write::Close => "closing",
        Write::Reopen => "reopening",
        Write::Respond => "responding",
        Write::Dismiss => "dismissing",
        Write::Defer => "deferring",
        Write::Release => "releasing",
        Write::Priority => "setting its priority",
    };
    format!("{doing}…")
}

/// What the entry asks for, drawn before what the reader types into it.
pub fn asks(write: Write) -> &'static str {
    match write {
        Write::Comment => "comment: ",
        Write::Close => "close, with the reason: ",
        Write::Reopen => "reopen: ",
        Write::Respond => "response: ",
        Write::Dismiss => "dismiss: ",
        Write::Defer => "defer until: ",
        Write::Release => "release: ",
        Write::Priority => "priority: ",
    }
}

/// What the entry asks for the reader's own words, which it keeps for the
/// press that answers the bead.
pub const RESPONSE_TO_KEEP: &str = "response, kept for the next press: ";

/// The field under a bead's A2UI surface for the reader's own words, holding
/// `words`, or a dash where they have typed none.
pub fn response_field(words: &str) -> String {
    let words = if words.is_empty() { "—" } else { words };
    format!("Response: {words}")
}

/// The Send beside that field.
pub fn response_button() -> String {
    format!("[ {} ]", make(Write::Respond))
}

/// What the entry asks for the value of an A2UI input labelled `label`,
/// with the form a date or a time is written in where the input takes one.
pub fn entering(label: &str, form: Option<&str>) -> String {
    match (label.trim(), form) {
        ("", Some(form)) => format!("{form}: "),
        ("", None) => "value: ".to_string(),
        (label, Some(form)) => format!("{label} ({form}): "),
        (label, None) if label.ends_with(|last: char| last.is_ascii_punctuation()) => {
            format!("{label} ")
        }
        (label, None) => format!("{label}: "),
    }
}

/// Why a value the reader entered into an A2UI input did not change it.
pub(crate) fn not_entered(why: &NotEntered) -> String {
    match why {
        NotEntered::NotAMoment(form) => format!("write it as {form}"),
        NotEntered::NotANumber => "write it as a number".to_string(),
        NotEntered::NoPlace(pointer) => {
            format!("the surface's data model has no place at {pointer}")
        }
    }
}

/// Why a value typed into an input's entry was not entered: the bead's
/// surface was stored afresh while the entry was open.
pub fn surface_changed() -> &'static str {
    "the bead's surface changed while the entry was open"
}

/// Why a write had no tracker to go to: the config in force names no project
/// the bead is in.
pub fn not_configured(project: &str) -> String {
    format!("the config names no project {project}")
}

/// Why a write that is made only with words was not made: the entry was left
/// with none in it.
pub const NOTHING_TYPED: &str = "nothing was typed";

/// Why a response was not made: the bead's A2UI surface has a Button that
/// answers it, so the surface alone says how it is answered.
pub const ANSWERED_BY_ITS_BUTTONS: &str = "a Button on its A2UI surface answers it";

/// Why a link a press on a Button gave was not opened: it is not an `http:`
/// or `https:` address with a host, which is the only kind `bdi` opens.
pub const NOT_A_WEB_ADDRESS: &str = "not a web address";

/// What the search prompt is drawn with before what the reader has typed.
///
/// The key is drawn beside what it took, the way every terminal a reader has
/// searched in draws it — which is the whole argument for `/` being the key.
pub const SEEKING: &str = "/";

/// A prompt, with what the reader has typed into it so far.
pub fn prompt(asks: &str, typed: &str) -> String {
    format!("{asks}{typed}")
}

/// A bead, named the only way a bead can be named across trackers.
pub fn bead_key(key: &BeadKey) -> String {
    format!("{} · {}", key.project, key.id)
}

/// A pane by its id and the session holding it, in that order: the id is
/// what the reader has seen on the bead's row and in a seat's own words, and
/// the session is what tells two of that id apart.
pub fn pane_key(key: &PaneKey) -> String {
    format!("{} in {}", key.id, key.session)
}

/// herdr's word for what a pane is doing.
///
/// Read verbatim except for `blocked`, which is a TTY prompt waiting and is
/// one of three different things this tool calls blocked; a bare "blocked" on
/// screen would be unreadable, so it is said in full.
pub fn pane_state(state: &PaneStatus) -> String {
    match state {
        PaneStatus::Idle => "idle".to_string(),
        PaneStatus::Working => "working".to_string(),
        PaneStatus::Done => "done".to_string(),
        PaneStatus::Blocked => "waiting at a prompt".to_string(),
        PaneStatus::Other(state) => quoted(state),
    }
}

/// A status outside bd's own set, said rather than swallowed.
pub fn unrecognised_status(status: &Status) -> Option<String> {
    match status {
        Status::Open
        | Status::InProgress
        | Status::Blocked
        | Status::Closed
        | Status::Deferred
        | Status::Pinned
        | Status::Hooked => None,
        Status::Other(status) => Some(format!(
            "a status bdi does not recognise: {}",
            quoted(status)
        )),
    }
}

/// What a badge drew less of than its config asked for.
///
/// Each names the key, because the key is what the reader goes and looks at:
/// the config that wrote the badge, or the beads that hold the value.
pub fn undrawn(undrawn: &Undrawn) -> String {
    match undrawn {
        Undrawn::Link { key } => {
            format!("no link for {key}: its value does not fit the link template")
        }
        Undrawn::Short { key } => {
            format!("no short form for {key}: its value does not fit the template")
        }
    }
}

/// A link built and then refused at the point of writing it, because the
/// bytes that would carry it end where a control character does and the
/// terminal reads what follows as its own.
///
/// Said rather than passed over, for the same reason as the rest: a badge
/// that has lost its link looks exactly like one that never had one.
pub fn unopenable_link(key: &str) -> String {
    format!("no link for {key}: it holds a control character")
}

/// A short form the row declined for the same reason, said because the row
/// draws no trace of a form it never said.
pub fn unopenable_short(key: &str) -> String {
    format!("no short form for {key}: it holds a control character")
}

/// bd's own word for a status, spelled as `bd list --json` writes it. One
/// outside bd's set is quoted, the way every borrowed word is.
pub fn status_word(status: &Status) -> String {
    match status {
        Status::Open => "open".to_string(),
        Status::InProgress => "in_progress".to_string(),
        Status::Blocked => "blocked".to_string(),
        Status::Closed => "closed".to_string(),
        Status::Deferred => "deferred".to_string(),
        Status::Pinned => "pinned".to_string(),
        Status::Hooked => "hooked".to_string(),
        Status::Other(status) => quoted(status),
    }
}

/// A status as a web page's status pill says it, in words that start a
/// sentence rather than `bd`'s.
pub fn status_said(status: &Status) -> String {
    match status {
        Status::Open => "Open",
        Status::InProgress => "In progress",
        Status::Blocked => "Blocked",
        Status::Closed => "Closed",
        Status::Deferred => "Deferred",
        Status::Pinned => "Pinned",
        Status::Hooked => "Hooked",
        Status::Other(status) => return quoted(status),
    }
    .to_string()
}

/// What the band at the head of a blocked bead's web page says above the
/// `count` beads it waits on.
pub fn waiting_on(count: usize) -> String {
    let bead = if count == 1 { "bead" } else { "beads" };
    format!("Waiting on {count} {bead}")
}

/// What heads the section of a bead's web page that holds `prose`:
/// `bd show`'s own section name, in sentence case.
pub fn prose(prose: Prose) -> &'static str {
    match prose {
        Prose::Description => "Description",
        Prose::Notes => "Notes",
    }
}

/// What heads a list on a bead's web page of the beads tied to it by
/// `ties`: `bd show`'s own section names, in sentence case, and the coined
/// name for the beads its description names.
pub fn tied(ties: Ties) -> &'static str {
    match ties {
        Ties::Parent => "Parent",
        Ties::DependsOn => "Depends on",
        Ties::Children => "Children",
        Ties::Blocks => "Blocks",
        Ties::Mentions => "Mentions",
    }
}

/// What a ready bead is said to be.
pub fn ready() -> &'static str {
    "ready"
}

/// Whether a bead is ready, or what it is blocked by, in the words `bd ready`
/// and `bd list` use. A bead that is neither, such as a deferred one or a
/// closed one, has nothing said of it.
pub fn readiness(ready: bool, blocked_by: &[String]) -> Option<String> {
    if ready {
        Some(self::ready().to_string())
    } else if blocked_by.is_empty() {
        None
    } else {
        Some(format!(
            "{}{}",
            blocked_by_ahead(),
            blocked_by.join(BETWEEN_BLOCKERS)
        ))
    }
}

/// What [`readiness`] says ahead of the beads a bead is blocked by.
pub fn blocked_by_ahead() -> &'static str {
    "blocked by: "
}

/// What [`readiness`] says between one bead a bead is blocked by and the
/// next.
const BETWEEN_BLOCKERS: &str = ", ";

/// The bead window's border title: which bead the reader is on, and — where
/// the window is too short for the whole of it — how far down it they have
/// got. The id comes first, because a title too long for the screen is cut
/// from its end.
///
/// The position is counted in rows of the bead as this window draws it,
/// which is what the reader is looking at and what a narrower window
/// rewraps. A bead the window holds whole says nothing about position: there
/// is nowhere else to be. Neither does a window with no room at all, where
/// nothing of the bead is on the screen to count.
pub fn bead_window_title(id: &str, from: usize, room: usize, total: usize) -> String {
    if room == 0 || total <= room {
        return id.to_string();
    }
    let first = from + 1;
    let last = from + room;
    format!("{id} · {first}–{last} of {total}")
}

/// The line over a bead's A2UI surface where the bead window draws it under
/// the description, saying so where the surface `replaces_a_part` of the
/// description, which the window then leaves out.
pub fn surface_drawn(replaces_a_part: bool) -> String {
    if replaces_a_part {
        "the bead's A2UI surface, in place of part of its description".to_string()
    } else {
        "the bead's A2UI surface".to_string()
    }
}

/// The line over a bead's description where its A2UI surface cannot be
/// drawn, saying why. What the surface itself names is quoted, because its
/// writer wrote it.
pub fn surface_refused(refusal: &Refusal) -> String {
    let why = match refusal {
        Refusal::Malformed => "it is not one whole A2UI v1.0 createSurface message".to_string(),
        Refusal::Version(version) => {
            format!(
                "it is in A2UI version {}, which bdi does not speak",
                quoted_name(version)
            )
        }
        Refusal::SurfaceId(id) => format!("it was written for {}, not this bead", quoted_name(id)),
        Refusal::Catalog(catalog) => {
            format!(
                "it names a catalog bdi does not know, {}",
                quoted_name(catalog)
            )
        }
        Refusal::Component(component) => {
            format!(
                "it uses {}, a component bdi does not draw",
                quoted_name(component)
            )
        }
        Refusal::AgentFunction(function) => format!(
            "it calls {}, a function the basic catalog does not define",
            quoted_name(function)
        ),
        Refusal::TooLarge => "it is too large to draw".to_string(),
        Refusal::Grows => "a field in it could lengthen a list it draws without limit".to_string(),
    };
    format!("the A2UI surface is not drawn: {why}")
}

/// The line over a bead's description on the page where A2UI's renderer,
/// running in the reader's browser, refuses the bead's surface.
pub fn surface_refused_by_the_renderer() -> &'static str {
    "the A2UI surface is not drawn: A2UI's renderer refused it"
}

/// The words the page sets either side of what A2UI's renderer said, after
/// the line `surface_refused_by_the_renderer` gives, where the renderer
/// said why it refused the surface. The page quotes the renderer's words
/// between them, cut short at `LONGEST_QUOTED_NAME` glyphs as a name a
/// surface wrote is, because the renderer's words can run long.
pub fn surface_refused_by_the_renderer_saying() -> (&'static str, &'static str) {
    (", saying “", "”")
}

/// The line over a bead's description on the page where the reader's
/// browser cannot load A2UI's renderer.
pub fn surface_renderer_not_loaded() -> &'static str {
    "the A2UI surface is not drawn: the page could not load A2UI's renderer"
}

/// The line over a bead's description on the page where A2UI's renderer
/// could not work out a part of the surface once the reader had changed
/// something in it, which keeps the surface under the whole description.
pub fn surface_drawn_in_part() -> &'static str {
    "part of the A2UI surface below is not drawn: A2UI's renderer could not work it out"
}

/// The line over a bead's A2UI surface on the page where the stored surface
/// changed while the reader was filling it in, and the new one binds no
/// place for some of what they gave.
pub fn surface_changed_dropping_words() -> &'static str {
    "some of what was given in the A2UI surface is gone: the surface changed and no longer asks for it"
}

/// The line over a bead's description on the page where the reader's
/// browser runs no script, which A2UI's renderer is.
pub fn surface_needs_script() -> &'static str {
    "the A2UI surface is not drawn: it needs the page's script"
}

/// A bead an edge names that the tracker's answer does not hold, which is
/// all the answer can say of it.
pub fn not_in_the_answer() -> &'static str {
    "not found in the tracker"
}

/// The warning for a bead a web page's address names that no tree the
/// forest draws holds, which the bead's id follows.
pub fn not_in_any_tree() -> &'static str {
    "This bead is not in any tree"
}

/// What a web page's bead view says over a bead that the list or the root
/// the page is drawn with leaves out of the forest beside it.
pub fn hidden_by_the_view() -> &'static str {
    "This view hides this bead"
}

/// The link on a web page that says only one sentence, back to the forest.
pub fn back() -> &'static str {
    "✕ back"
}

/// What the link on a web page's bead view that goes back to `list` says to
/// a reader who hears the page, as `Esc` goes back in the terminal. A phone
/// shows the list's name alone.
pub fn back_to(list: &str) -> String {
    format!("Back to {list}")
}

/// The entry in a web page's list menu that draws the trees, as leaving the
/// last view does in the terminal.
pub fn every_tree() -> &'static str {
    "All trees"
}

/// The heading over the views the config names, in the web page's menu.
pub fn views() -> &'static str {
    "Views"
}

/// The web page's switch that lists only ready beads, as `r` does.
pub fn ready_only() -> &'static str {
    "Ready"
}

/// The web page's search, as `/` is.
pub fn find() -> &'static str {
    "Find"
}

/// The prompt an empty search field on a web page shows.
pub fn find_prompt() -> &'static str {
    "Find a bead by title or id"
}

/// The link on a web page's bead view that draws the bead as the only root,
/// as `F` does.
pub fn only_this_tree() -> &'static str {
    "Show only this tree"
}

/// The button on a web page's bead view that copies the bead's id.
pub fn copy_id() -> &'static str {
    "Copy id"
}

/// What the copy button says once it has copied the id.
pub fn copied() -> &'static str {
    "Copied"
}

/// The field on a writable web page's bead view that takes a write's words,
/// as the terminal's entry asks for them, or nothing for a write made with
/// none.
pub fn words_for(write: Write) -> Option<&'static str> {
    match write {
        Write::Comment => Some("Comment"),
        Write::Close => Some("Close, with the reason"),
        Write::Respond => Some("Response"),
        Write::Defer => Some("Defer until"),
        Write::Priority => Some("Priority"),
        Write::Reopen | Write::Dismiss | Write::Release => None,
    }
}

/// The button in the row at the end of a writable web page's bead view that
/// opens a write's entry.
pub fn write_named(write: Write) -> &'static str {
    match write {
        Write::Comment => "Comment",
        Write::Close => "Close",
        Write::Reopen => "Reopen",
        Write::Respond => "Respond",
        Write::Dismiss => "Dismiss",
        Write::Defer => "Defer",
        Write::Release => "Release",
        Write::Priority => "Priority",
    }
}

/// What a write's entry on a writable web page says it does, where its name
/// alone does not say.
pub fn write_hint(write: Write) -> Option<&'static str> {
    match write {
        Write::Close => Some("The reason is optional."),
        Write::Reopen => Some("Sets the bead back to open."),
        Write::Respond => Some("Adds the response as a comment and closes the bead."),
        Write::Dismiss => Some("Closes the bead without a response."),
        Write::Comment | Write::Defer | Write::Release | Write::Priority => None,
    }
}

/// What the row of writes at the end of a writable web page's bead view is
/// called to a reader that cannot see it.
pub fn write_to_this_bead() -> &'static str {
    "Write to this bead"
}

/// The days a writable web page's deferral offers to pick rather than type,
/// each with bd's word for it, which is what the pick posts.
pub const DEFER_PICKS: [(&str, &str); 3] = [
    ("Tomorrow", "tomorrow"),
    ("Next monday", "next monday"),
    ("In a week", "+1w"),
];

/// What the field a date is typed into on a writable web page's deferral
/// says while it is empty, under the days it offers to pick.
pub fn defer_placeholder() -> &'static str {
    "or a date, such as 2026-12-14"
}

/// What a writable web page's priority cell, showing `priority`, says it
/// does to a reader that cannot see it.
pub fn change_priority(priority: &str) -> String {
    format!("Priority {priority}, change it")
}

/// The button on a writable web page's bead view that makes a write, in
/// beads' word for it.
pub fn make(write: Write) -> &'static str {
    match write {
        Write::Comment => "Add comment",
        Write::Close => "Close",
        Write::Reopen => "Reopen",
        Write::Respond => "Respond",
        Write::Dismiss => "Dismiss",
        Write::Defer => "Defer",
        Write::Release => "Release",
        Write::Priority => "Set priority",
    }
}

/// What a web page says where it refused a write because the post's origin,
/// `origin` where it named one, is not the page's own at `host`. A proxy that
/// rewrites Host makes every write look this way, so both are named. An
/// origin of `null` is a browser declining to name one.
pub fn posted_from_elsewhere(origin: Option<&str>, host: &str) -> String {
    match origin.filter(|origin| *origin != "null") {
        Some(origin) => format!(
            "bdi web refused the write: it was posted from {origin}, which is not \
             a page at {host}. A proxy in front of bdi web has to pass on the \
             Host the browser asked for."
        ),
        None => "bdi web refused the write: the browser did not say which page it \
                 was posted from."
            .to_string(),
    }
}

/// What a web page says where it refused a write whose form carried no token
/// this run of bdi web issued for it, as a form left open across a restart
/// does.
pub fn form_not_issued() -> &'static str {
    "bdi web refused the write: its form did not come from this bdi web, or \
     came from it before it restarted. Go back to the bead and write it again."
}

/// What a web page says where bd refused a write, with what bd said.
pub fn not_written(why: &str) -> String {
    format!("bd did not make the write: {why}")
}

/// The name each cell of a web bead page's grid of fields goes by: `bd
/// show`'s own word for the field, and beads' word for progress.
pub mod field {
    pub const PRIORITY: &str = "Priority";
    pub const TYPE: &str = "Type";
    pub const ASSIGNEE: &str = "Assignee";
    pub const AGENT: &str = "Agent";
    pub const WATCHED_BY: &str = "Watched by";
    pub const PROGRESS: &str = "Progress";
    pub const CREATED: &str = "Created";
    pub const UPDATED: &str = "Updated";
    pub const CREATED_BY: &str = "Created by";
    pub const STARTED: &str = "Started";
    pub const CLOSED: &str = "Closed";
    pub const DEFERRED_UNTIL: &str = "Deferred until";
}

/// A bead's priority as `bd` writes it.
pub fn priority(priority: u8) -> String {
    format!("P{priority}")
}

/// The day an instant falls on at `offset`, as a reader writes a date.
pub fn day(at: DateTime<Utc>, offset: FixedOffset) -> String {
    at.with_timezone(&offset).format("%-d %b %Y").to_string()
}

/// How far through a bead's tree is, in words.
pub fn done_of(finished: usize, total: usize) -> String {
    format!("{finished} of {total} done")
}

/// What the band over a web page drawn with one bead as its only root says
/// before the link to that bead.
pub fn showing_only() -> &'static str {
    "Showing only"
}

/// The words of the band's link to the bead a web page is drawn with as
/// its only root.
pub fn this_tree() -> &'static str {
    "this tree"
}

/// The link on a web page drawn with one bead as its only root that puts
/// every tree back, as `F` does again.
pub fn show_all() -> &'static str {
    "Show all"
}

/// What the band over a web page says of a bead it was started on that no
/// read has drawn yet, which it will be drawn with as its only root once one
/// does. The bead is named as the command line names it, with its project.
pub fn waiting_to_show_only(project: &str, id: &str) -> String {
    format!("Showing only {project}:{id}'s tree once it is read")
}

/// The web page's links to the match before and the match after, as `N`
/// and `n` step, each drawn as its mark and said as its words.
pub const MATCH_BEFORE: (&str, &str) = ("‹", "previous match");
pub const MATCH_AFTER: (&str, &str) = ("›", "next match");

/// What a web page's fold control does to `what`, whose fold is open.
pub fn fold(what: &str) -> String {
    format!("Fold {what}")
}

/// What a web page's fold control does to `what`, whose fold is shut.
pub fn unfold(what: &str) -> String {
    format!("Unfold {what}")
}

/// The product's name, which a web page calls itself by. `bdi` names only
/// the command.
pub const PRODUCT: &str = "beady-eye";

/// A web page's title where the page is about the bead titled `title`.
pub fn bead_page_title(title: &str) -> String {
    format!("{title} · {PRODUCT}")
}

/// What a web page says before it has read any tracker.
pub fn not_read_yet() -> &'static str {
    "beady-eye has not finished reading its trackers yet"
}

/// What a web page says at an address longer than it reads, which only
/// the folds it carries can make it.
pub fn address_too_long() -> &'static str {
    "beady-eye cannot read an address carrying this many folds"
}

/// What a web page says at an address it has no page for.
pub fn no_page_here() -> &'static str {
    "beady-eye has no page at this address"
}

/// A kind of edge outside the two `bdi` knows, said as bd's word for it.
pub fn edge_kind(kind: &str) -> String {
    quoted(kind)
}

/// Vocabulary from bd or herdr that neither project's own set covers: marked
/// as theirs rather than said in `bdi`'s voice.
fn quoted(word: &str) -> String {
    format!("“{word}”")
}

/// The longest a name a surface wrote is quoted, in glyphs.
pub(crate) const LONGEST_QUOTED_NAME: usize = 64;

/// A name a surface wrote, quoted, and cut short where it is long: a
/// surface can write a name of any length, and the line quoting it says why
/// the surface is not drawn rather than repeating what it said.
fn quoted_name(name: &str) -> String {
    if name.chars().count() <= LONGEST_QUOTED_NAME {
        return quoted(name);
    }
    let head: String = name.chars().take(LONGEST_QUOTED_NAME - 1).collect();
    quoted(&format!("{head}{CUT}"))
}

/// What a pane says of itself, set into a sentence `bdi` is saying about it.
///
/// It sits directly after the pane it belongs to, ahead of anything else the
/// sentence has to say, because a sentence too long for the width is cut from
/// the right.
fn saying(caption: &str) -> String {
    format!(" {}", quoted(caption))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name the surface wrote is quoted whole where it is short, and cut
    /// short where it is long, so the line saying why stays a line or two
    /// above the description however much the surface wrote.
    #[test]
    fn a_long_name_a_surface_wrote_is_cut_short_in_the_line_saying_why() {
        assert_eq!(
            surface_refused(&Refusal::Component("Chart".to_string())),
            "the A2UI surface is not drawn: it uses “Chart”, a component bdi does not draw"
        );
        let said = surface_refused(&Refusal::Component("Chart".repeat(10_000)));
        let quoted = said
            .split_once('“')
            .and_then(|(_, rest)| rest.split_once('”'))
            .map(|(inside, _)| inside)
            .expect("the name is quoted");
        assert_eq!(quoted.chars().count(), LONGEST_QUOTED_NAME);
        assert!(quoted.ends_with(CUT), "{quoted}");
        assert!(said.ends_with("”, a component bdi does not draw"), "{said}");
    }

    /// The page quotes what A2UI's renderer said where it refused a
    /// surface as a name the surface wrote is quoted.
    #[test]
    fn the_renderers_words_are_quoted_as_a_name_a_surface_wrote() {
        let (before, after) = surface_refused_by_the_renderer_saying();
        assert_eq!(
            format!("{before}no ink{after}"),
            format!(", saying {}", quoted_name("no ink"))
        );
    }
    use crate::model::types::testing::{
        an_unanswered, an_unplaced, an_unreadable, an_unstarted, key as pane_key,
    };
    use crate::model::types::Unreadable;
    use crate::view::fitted::columns;
    use crate::view::tests::{
        every_failure_kind, every_join_source, every_mark, every_notice, every_said,
        every_tracker_failure, says,
    };
    use pretty_assertions::assert_eq;
    use ratatui::text::Span;

    /// The two shapes bd writes when it cannot open a tracker, measured
    /// against this repo's own tracker on 2026-08-30. Both name a database, a
    /// host and a user, and none of it may reach a phrase.
    const REFUSED: &str = r#"Error: failed to open database: failed to check if database "arkham" exists on server db.example.invalid:3306: Error 1045 (28000): Access denied for user 'arkham'"#;
    const UNREACHABLE: &str = "Error: failed to open database: Dolt server unreachable at nosuchhost.invalid:3306: dial tcp: lookup nosuchhost.invalid: no such host";

    fn key(id: &str) -> BeadKey {
        BeadKey {
            project: "summit-works".into(),
            id: id.into(),
        }
    }

    /// Every phrase this module can produce, over every variant of every enum
    /// it takes.
    ///
    /// The enums are walked rather than listed, so a variant added to one of
    /// them stops this compiling until it has been given a place. What that
    /// buys is that no variant can be *ignored* — the sentence used to rest
    /// on seven array literals staying in step by hand, and one of them had
    /// already fallen behind.
    ///
    /// It is not that every variant is *reached*. The compiler makes you
    /// answer for a new one; it cannot make you answer `Some`. A chain given
    /// a terminating arm compiles, runs, and yields what it always did, and
    /// the error you cleared to get there reads as the check having worked.
    /// `view`'s own note on these walks says the same thing of all of them.
    ///
    /// Where a variant carries fields it has shapes as well, and no walk can
    /// enumerate those. The walk takes one shape of each variant and the
    /// shapes that read differently are listed beside it, as the sample they
    /// are rather than as a second total claim.
    fn every_phrase() -> Vec<String> {
        let mut said: Vec<String> = Vec::new();

        for failure in every_tracker_failure() {
            said.push(tracker_failure(&failure));
            said.push(failed_project(&FailedProject {
                project: "summit-works".into(),
                tracker: failure,
            }));
        }

        said.push(behind_the_journal(&["summit-works".to_string()]));

        for fact in every_notice() {
            said.push(notice(&fact));
            said.push(brief_notice(&fact));
        }

        for answer in every_said() {
            said.push(super::said(&answer));
        }

        // A search that found one bead reads as its own sentence rather than
        // as `1 of 1`, so the shape is here beside the walk's.
        said.push(super::said(&Said::Matched {
            key: key("smt-4kd3p.20"),
            at: 1,
            of: 1,
        }));

        // The prompt with something typed into it and with nothing, because
        // an empty one is what a reader sees the instant they press the key.
        said.push(prompt(SEEKING, "bdi-2bb.37"));
        said.push(prompt(SEEKING, ""));
        for write in [
            Write::Comment,
            Write::Close,
            Write::Reopen,
            Write::Respond,
            Write::Dismiss,
            Write::Defer,
            Write::Release,
            Write::Priority,
        ] {
            said.push(prompt(asks(write), "tomorrow"));
            said.push(super::said(&Said::Writing {
                bead: key("smt-4kd3p.20"),
                write,
            }));
            said.push(super::said(&Said::Written {
                bead: key("smt-4kd3p.20"),
                write,
            }));
            said.extend(words_for(write).map(str::to_string));
            said.push(make(write).to_string());
            said.push(write_named(write).to_string());
            said.extend(write_hint(write).map(str::to_string));
        }
        said.extend(DEFER_PICKS.iter().map(|(pick, _)| pick.to_string()));
        said.push(defer_placeholder().to_string());
        said.push(change_priority("P2"));
        said.push(write_to_this_bead().to_string());
        said.push(not_configured("summit-works"));
        said.push(NOTHING_TYPED.to_string());

        for rule in every_anomaly() {
            said.push(anomaly(&rule));
        }

        // The shapes inside a rule, which are a sample and not a roster: the
        // refusal an orphan claim carries reads as its own sentence, and an
        // age is said in the singular or the plural.
        for rule in [
            Anomaly::OrphanClaim {
                refused: Some(Conflict::PaneInAnotherProject {
                    bead: key("smt-4kd3p.20"),
                    pane: pane_key("wCM:pD"),
                    pane_project: None,
                }),
            },
            Anomaly::OrphanClaim {
                refused: Some(Conflict::SeveralBeadsNameOnePane {
                    pane: pane_key("wCM:p9"),
                    caption: None,
                    beads: vec![key("smt-4kd3p.20"), key("smt-4kd3p.1")],
                }),
            },
            Anomaly::StaleClaim { days: 58 },
        ] {
            said.push(anomaly(&rule));
        }

        for clash in every_conflict() {
            said.push(conflict(&clash));
        }

        // The shapes inside a disagreement, a sample as above: a contested
        // pane's own caption is said where it has one, and a pane under no
        // configured project at all is named differently from one under
        // another.
        for clash in [
            Conflict::SeveralBeadsNameOnePane {
                pane: pane_key("wCM:p9"),
                caption: Some("smt-4kd3p.1: rebuild the installer image".into()),
                beads: vec![key("smt-4kd3p.20"), key("smt-4kd3p.1")],
            },
            Conflict::PaneInAnotherProject {
                bead: key("smt-4kd3p.20"),
                pane: pane_key("wCM:pD"),
                pane_project: None,
            },
        ] {
            said.push(conflict(&clash));
        }

        said.push(no_bead_to_tail().to_string());
        said.push(no_agent_to_tail().to_string());
        said.push(no_session_to_tail().to_string());
        said.push(pane_being_read().to_string());
        for kind in every_failure_kind() {
            said.push(pane_unreadable(kind).to_string());
        }
        said.push(root_unread().to_string());
        said.push(root_not_found().to_string());
        for why in every_unreachable() {
            said.push(unreachable(&why));
        }
        for count in [1, 3] {
            said.push(elided(count));
            said.push(unfinished_beneath(count));
            said.push(agents_beneath(count));
            said.push(anomalies_beneath(count));
            said.push(anomalies_beneath_briefly(count));
            said.push(failed_projects(count));
            said.push(conflicts(count));
            for with_findings in [0, 1, count] {
                said.push(hidden_trees(count, with_findings));
            }
            said.push(unattributed(count));
            said.push(unconfigured(count));
        }
        said.push(claim_refused().to_string());
        said.push(orphaned_dependency(1));
        said.push(orphaned_dependency(3));
        said.push(cycle(1));
        said.push(cycle(3));
        said.push(scoped_by_the_directory("summit-works"));
        said.push(all_projects_reads_the_rest().to_string());

        for source in every_join_source() {
            said.extend(join_caveat(source).map(str::to_string));
        }

        // Every frame of the mark and every unit an age is said in: the
        // instant decides which of each is drawn, so the whole vocabulary
        // only appears if this walks them.
        for frame in 0..TURNING.len() as i64 {
            said.push(
                mark(
                    collecting(),
                    an_instant() + TimeDelta::milliseconds(frame * FRAME_MS),
                )
                .to_string(),
            );
        }
        // Every mark, the turning one included. Its frames are walked above
        // and this reaches it once more, which costs a duplicate and keeps
        // the walk total — the mark for a collection that has stopped
        // answering was the phrase the hand-written pair left out.
        for state in every_mark() {
            said.push(mark(resting_or_turning(state), an_instant()).to_string());
        }
        for ago in [1, 90, 5_000, 200_000] {
            said.extend(last_read(
                resting(Mark::Read),
                an_instant() + TimeDelta::seconds(ago),
            ));
        }

        said
    }

    /// One of every anomaly rule, walked so the compiler asks when a rule is
    /// added. See `view::tests::every_failure_kind` for what the walk does
    /// and does not prove; the values inside a rule are the caller's to
    /// vary, and `every_phrase` varies them.
    fn every_anomaly() -> impl Iterator<Item = Anomaly> {
        std::iter::successors(
            Some(Anomaly::OrphanClaim { refused: None }),
            |rule| match rule {
                Anomaly::OrphanClaim { .. } => Some(Anomaly::StalePane),
                Anomaly::StalePane => Some(Anomaly::StaleClaim { days: 1 }),
                Anomaly::StaleClaim { .. } => Some(Anomaly::Unwatched),
                Anomaly::Unwatched => None,
            },
        )
    }

    /// One of every reason a blocker is not drawn, walked for the same reason
    /// as [`every_anomaly`].
    fn every_unreachable() -> impl Iterator<Item = Unreachable> {
        let projects = || vec!["dunwich".to_string(), "ferry".to_string()];
        std::iter::successors(
            Some(Unreachable::NotHeld {
                projects: projects(),
            }),
            move |why| match why {
                Unreachable::NotHeld { .. } => Some(Unreachable::HeldBySeveral {
                    projects: projects(),
                }),
                Unreachable::HeldBySeveral { .. } => Some(Unreachable::NotRead {
                    projects: projects(),
                }),
                Unreachable::NotRead { .. } => Some(Unreachable::HeldByUnread {
                    project: "ferry".to_string(),
                }),
                Unreachable::HeldByUnread { .. } => Some(Unreachable::Unconfigured),
                Unreachable::Unconfigured => None,
            },
        )
    }

    /// One of every disagreement the join reports rather than resolves,
    /// walked for the same reason as [`every_anomaly`].
    fn every_conflict() -> impl Iterator<Item = Conflict> {
        std::iter::successors(
            Some(Conflict::BeadAndPaneDisagree {
                bead: key("smt-4kd3p.20"),
                named_by_bead: pane_key("wCM:p9"),
                named_by_pane: pane_key("wCM:p6"),
            }),
            |clash| match clash {
                Conflict::BeadAndPaneDisagree { .. } => Some(Conflict::SeveralPanesNameOneBead {
                    bead: key("smt-4kd3p.20"),
                    panes: vec![pane_key("wCM:p9"), pane_key("wCM:p6")],
                }),
                Conflict::SeveralPanesNameOneBead { .. } => {
                    Some(Conflict::SeveralBeadsNameOnePane {
                        pane: pane_key("wCM:p9"),
                        caption: None,
                        beads: vec![key("smt-4kd3p.20"), key("smt-4kd3p.1")],
                    })
                }
                Conflict::SeveralBeadsNameOnePane { .. } => Some(Conflict::PaneInAnotherProject {
                    bead: key("smt-4kd3p.20"),
                    pane: pane_key("wCM:p9"),
                    pane_project: Some("meadow".into()),
                }),
                Conflict::PaneInAnotherProject { .. } => Some(Conflict::PaneIdInSeveralSessions {
                    bead: key("smt-4kd3p.20"),
                    pane_id: "wCM:p9".into(),
                    sessions: vec!["default".into(), "kadath".into()],
                }),
                Conflict::PaneIdInSeveralSessions { .. } => {
                    Some(Conflict::SeveralBeadsNameOneAgentSession {
                        agent_session: "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952".into(),
                        pane: pane_key("wCM:p9"),
                        caption: None,
                        beads: vec![key("smt-4kd3p.20"), key("smt-4kd3p.1")],
                    })
                }
                Conflict::SeveralBeadsNameOneAgentSession { .. } => {
                    Some(Conflict::AgentSessionInSeveralPanes {
                        bead: key("smt-4kd3p.20"),
                        agent_session: "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952".into(),
                        panes: vec![pane_key("wCM:p9"), pane_key("wCM:p6")],
                    })
                }
                Conflict::AgentSessionInSeveralPanes { .. } => {
                    Some(Conflict::PaneHoldsAnotherAgentSession {
                        bead: key("smt-4kd3p.20"),
                        pane: pane_key("wCM:p9"),
                        agent_session: "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952".into(),
                        pane_agent_session: "e07b2d41-9c3a-4f58-8b16-3d9a0c7e4f25".into(),
                    })
                }
                Conflict::PaneHoldsAnotherAgentSession { .. } => None,
            },
        )
    }

    fn an_instant() -> chrono::DateTime<chrono::Utc> {
        use chrono::TimeZone;
        chrono::Utc
            .with_ymd_and_hms(2026, 8, 30, 10, 22, 14)
            .unwrap()
    }

    /// A project being read now, with the read it is replacing still under
    /// it.
    fn collecting() -> Freshness {
        Freshness {
            mark: Mark::Collecting,
            read_at: Some(an_instant()),
        }
    }

    /// A project nothing is reading, wearing the mark its last collection
    /// earned.
    fn resting(at_rest: Mark) -> Freshness {
        Freshness {
            mark: at_rest,
            read_at: Some(an_instant()),
        }
    }

    /// The whole cell, as one string, for a test about when it changes
    /// rather than about what it says.
    fn cell(freshness: Freshness, now: chrono::DateTime<chrono::Utc>) -> String {
        match last_read(freshness, now) {
            Some(age) => format!("{} {age}", mark(freshness, now)),
            None => mark(freshness, now).to_string(),
        }
    }

    /// The startup frame is the one state with no age: nothing has come back,
    /// so there is no read to date the rows to and no rows either.
    #[test]
    fn a_project_read_by_nothing_yet_has_no_age_to_say() {
        let starting = Freshness {
            mark: Mark::Collecting,
            read_at: None,
        };

        assert_eq!(last_read(starting, an_instant()), None);
    }

    /// One unit, chosen by how old the read is. A minute is where seconds
    /// stop being worth counting, an hour where minutes do, and a day where
    /// hours do.
    #[test]
    fn an_age_is_said_in_the_coarsest_unit_that_still_says_it() {
        let said = |seconds| {
            last_read(
                resting(Mark::Read),
                an_instant() + TimeDelta::seconds(seconds),
            )
            .expect("a project that has been read has an age")
        };

        assert_eq!(
            [
                said(0),
                said(59),
                said(60),
                said(3_599),
                said(3_600),
                said(86_399),
                said(86_400)
            ],
            ["0s ago", "59s ago", "1m ago", "59m ago", "1h ago", "23h ago", "1d ago"]
        );
    }

    /// A system clock stepping backwards between the read and the frame is
    /// the one thing that can produce this, and `-3s ago` would say the rows
    /// arrive in the future.
    #[test]
    fn a_read_stamped_ahead_of_the_frame_reads_as_this_instant() {
        let said = last_read(resting(Mark::Read), an_instant() - TimeDelta::seconds(30));

        assert_eq!(said.as_deref(), Some("0s ago"));
    }

    /// Graeme, on the mark at rest: *"when not collecting, the spinner can be
    /// replaced with something to indicate success/failure so that it doesn't
    /// jump around"*. A state apiece, and the mark is what tells them apart —
    /// the age beside it says the same kind of thing in all of them.
    ///
    /// Walked, so a state added to the enum arrives here with no glyph and
    /// this says so. The list it is compared against is in the walk's order.
    #[test]
    fn each_state_of_a_collection_wears_its_own_mark() {
        let said: Vec<&str> = every_mark()
            .map(|state| mark(resting_or_turning(state), an_instant()))
            .collect();

        assert_eq!(said, ["⠴", "⠿", "✓", "⚠", "?"]);
    }

    /// The bead: the cell changed shape rather than content every time a
    /// collection started and ended, so the words beside it jumped. Every
    /// mark is one column, so nothing after it moves.
    #[test]
    fn every_mark_is_one_column_so_the_cell_never_changes_width() {
        for state in every_mark() {
            for frame in 0..TURNING.len() as i64 {
                let at = an_instant() + TimeDelta::milliseconds(frame * FRAME_MS);
                let drawn = mark(resting_or_turning(state), at);

                // Measured the way `Fitted` measures, so the claim is about
                // the columns the layout will give it rather than about
                // bytes or characters.
                assert_eq!(
                    columns(&[Span::raw(drawn)]),
                    1,
                    "{state:?} draws {drawn:?} at frame {frame}"
                );
            }
        }
    }

    /// A `Freshness` in whichever state `at_rest` names, turning included.
    fn resting_or_turning(at_rest: Mark) -> Freshness {
        Freshness {
            mark: at_rest,
            read_at: Some(an_instant()),
        }
    }

    /// The whole of what `holds_for` promises, over every state the cell can
    /// be in: what is drawn now is still what would be drawn at any instant
    /// before it runs out, and is not what would be drawn the instant it
    /// does. A deadline longer than that draws a line that has stopped being
    /// true; a shorter one wakes the loop to redraw what is already there.
    #[test]
    fn what_is_drawn_holds_exactly_as_long_as_holds_for_says() {
        for offset in [0, 1, 37, 79, 80, 500, 999, 1_500, 61_000, 3_601_000] {
            let now = an_instant() + TimeDelta::milliseconds(offset);
            for state in every_mark().map(resting_or_turning) {
                let held = holds_for(state, now)
                    .expect("a project that has been read says something that expires")
                    .as_millis() as i64;
                let still = now + TimeDelta::milliseconds(held - 1);
                let over = now + TimeDelta::milliseconds(held);

                assert_eq!(
                    cell(state, now),
                    cell(state, still),
                    "{state:?} at +{offset}ms changed before its {held}ms was up"
                );
                assert_ne!(
                    cell(state, now),
                    cell(state, over),
                    "{state:?} at +{offset}ms said the same after its {held}ms was up"
                );
            }
        }
    }

    /// An age says a different thing a second later with nothing having
    /// happened, so the screen has to be redrawn for it. Held to the unit's
    /// own boundary rather than a whole unit from now: a read four days old
    /// is redrawn when it becomes five, not at some arbitrary offset from it.
    #[test]
    fn an_age_holds_only_until_its_own_units_next_boundary() {
        let held = |seconds, millis| {
            holds_for(
                resting(Mark::Read),
                an_instant() + TimeDelta::seconds(seconds) + TimeDelta::milliseconds(millis),
            )
        };

        assert_eq!(
            [
                held(0, 250),
                held(59, 0),
                held(60, 0),
                held(3_599, 0),
                held(3_600, 0),
                held(86_400, 0),
            ],
            [
                Some(Duration::from_millis(750)),
                Some(Duration::from_secs(1)),
                Some(Duration::from_secs(60)),
                Some(Duration::from_secs(1)),
                Some(Duration::from_secs(3_600)),
                Some(Duration::from_secs(86_400)),
            ]
        );
    }

    /// Held to the words themselves: at the instant it names they are shorter
    /// than the instant before, and nowhere sooner are they shorter than now.
    #[test]
    fn an_age_shortens_when_it_is_said_in_the_next_unit_up() {
        let read = an_instant();
        for elapsed in [0, 1, 9_999, 59_999, 60_000, 599_000, 3_599_999, 3_600_000] {
            let now = read + TimeDelta::milliseconds(elapsed);
            let left = shortens_in(read, now).expect("a unit up from here");
            let then = now + TimeDelta::from_std(left).expect("a delta");
            let before = then - TimeDelta::milliseconds(1);

            assert!(
                age(then - read).len() < age(before - read).len(),
                "{} is not shorter than {}",
                age(then - read),
                age(before - read)
            );
            assert!(age(before - read).len() >= age(now - read).len());
        }
        assert_eq!(shortens_in(read, read + TimeDelta::days(1)), None);
    }

    /// Never nothing. A deadline of no time at all would wake the loop, find
    /// the words unchanged, and ask for no time again.
    #[test]
    fn an_age_always_holds_for_some_time_however_the_clocks_stand() {
        for seconds in [-30, 0, 1, 59, 60, 3_600, 86_400, 500_000] {
            let held = holds_for(
                resting(Mark::Read),
                an_instant() + TimeDelta::seconds(seconds),
            );
            assert!(held > Some(Duration::ZERO), "{seconds}s: {held:?}");
        }
    }

    /// The bead's own warning. The cell says two things and holds only as
    /// long as the shorter: a project read half a second ago and being read
    /// again is due a redraw when the age turns over, well inside the frame
    /// the mark is on. A deadline of a whole frame would leave `0s ago` on
    /// the screen into its second second.
    #[test]
    fn a_cell_saying_two_things_holds_only_as_long_as_the_shorter_of_them() {
        let now = an_instant() + TimeDelta::milliseconds(960);

        assert_eq!(
            holds_for(collecting(), now),
            Some(Duration::from_millis(40)),
            "the age is 40ms from turning over and the frame is further off"
        );
        assert_eq!(
            holds_for(resting(Mark::Read), now),
            Some(Duration::from_millis(40))
        );
    }

    /// The other way round: an age that is not going to change for another
    /// day leaves the turning mark deciding when the screen is next due.
    #[test]
    fn a_day_old_project_being_read_is_redrawn_for_the_mark_rather_than_the_age() {
        let now = an_instant() + TimeDelta::seconds(86_400);

        assert_eq!(holds_for(collecting(), now), Some(FRAME));
        assert_eq!(
            holds_for(resting(Mark::Read), now),
            Some(Duration::from_secs(86_400))
        );
    }

    /// A mark at rest changes when a collection does something and never on
    /// its own, so a project with no age under it puts no deadline on the
    /// screen at all.
    #[test]
    fn a_resting_mark_over_a_project_never_read_asks_for_no_deadline() {
        let never_read = Freshness {
            mark: Mark::Read,
            read_at: None,
        };

        assert_eq!(holds_for(never_read, an_instant()), None);
    }

    /// A mark that is turning is one frame from being out of date whatever
    /// else is on the screen.
    #[test]
    fn a_turning_mark_holds_for_exactly_one_frame() {
        let starting = Freshness {
            mark: Mark::Collecting,
            read_at: None,
        };

        assert_eq!(holds_for(starting, an_instant()), Some(FRAME));
    }

    /// The mark turns, which is the whole of why it is a spinner and not a
    /// word: a still mark says a collection is running and says nothing about
    /// whether `bdi` is still alive.
    #[test]
    fn the_collecting_mark_is_on_a_different_frame_one_frame_later() {
        let frame = |at| mark(collecting(), at);

        assert_ne!(
            frame(an_instant()),
            frame(an_instant() + TimeDelta::milliseconds(FRAME_MS))
        );
    }

    /// Every frame is drawn before any is drawn twice, so the mark turns
    /// evenly rather than resting on one of them.
    #[test]
    fn the_mark_turns_through_every_frame_before_it_comes_round_again() {
        let frames: Vec<&str> = (0..TURNING.len() as i64)
            .map(|frame| {
                mark(
                    collecting(),
                    an_instant() + TimeDelta::milliseconds(frame * FRAME_MS),
                )
            })
            .collect();

        let mut distinct = frames.clone();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(distinct.len(), frames.len(), "{frames:?}");
        assert_eq!(
            mark(
                collecting(),
                an_instant() + TimeDelta::milliseconds(TURNING.len() as i64 * FRAME_MS)
            ),
            frames[0]
        );
    }

    /// Two redraws inside one frame's worth of time show the same frame. A
    /// keystroke redraws the screen, and a mark counted per redraw would jump
    /// forward for one.
    #[test]
    fn a_redraw_within_one_frame_shows_the_frame_already_on_the_screen() {
        let frame = |at| mark(collecting(), at);
        let at = an_instant() + TimeDelta::milliseconds(FRAME_MS / 2);

        assert_eq!(frame(at), frame(at + TimeDelta::milliseconds(1)));
    }

    /// A mark at rest is a still glyph and stays on whichever one its last
    /// collection earned: a resting mark that turned would read as a
    /// collection running.
    ///
    /// Which of them are at rest is asked of the enum rather than listed, so
    /// a mark added to it has to be put on one side or the other before this
    /// compiles. Only the turning one is not.
    #[test]
    fn a_mark_at_rest_is_the_same_glyph_a_frame_later() {
        let at_rest = every_mark().filter(|state| match state {
            Mark::Collecting => false,
            Mark::Unanswered | Mark::Read | Mark::Refused | Mark::Lapsed => true,
        });

        for state in at_rest {
            let frame = |at| mark(resting_or_turning(state), at);

            assert_eq!(
                frame(an_instant()),
                frame(an_instant() + TimeDelta::milliseconds(FRAME_MS))
            );
        }
    }

    /// The collector's own account of a command that failed with `text`.
    fn detail_of(text: &str) -> String {
        RunFailure::from_exit("sh", Some(1), text).to_string()
    }

    /// The constraint, end to end: a command fails with the text bd really
    /// writes, and none of it — nor the words the collector wrote about it —
    /// can be found in anything this module can say. bd's words of a
    /// tracker that did not answer are kept on purpose, so only what the
    /// collector wrote about one is looked for.
    #[test]
    fn nothing_a_tool_wrote_reaches_a_phrase() {
        let mut poison: Vec<String> = ["arkham", "db.example.invalid", "Access denied", "1045"]
            .iter()
            .map(|token| token.to_string())
            .collect();
        poison.push(REFUSED.to_string());
        poison.push(detail_of(REFUSED));
        poison.push(detail_of(UNREACHABLE));

        let said = every_phrase();
        let leaked: Vec<&String> = poison
            .iter()
            .filter(|text| said.iter().any(|phrase| phrase.contains(text.as_str())))
            .collect();

        assert_eq!(leaked, Vec::<&String>::new());
    }

    /// A `&'static str` cannot hold text a tool produced at runtime, so the
    /// phrases that are one are clean by construction rather than by test.
    ///
    /// The notices are not among them any more: one of them names the pid of
    /// the process holding the inbound channel, which no `&'static str` can
    /// carry. What it carries instead is a `u32` the kernel gave, so nothing
    /// a tool wrote can reach it by any path — and both notices are in
    /// `every_phrase`, which is where the guarantee is now made.
    #[test]
    fn the_failure_phrases_are_static() {
        let _: fn(&TrackerFailure) -> &'static str = redacted;
        let _: fn(JoinSource) -> Option<&'static str> = join_caveat;
        let _: fn() -> &'static str = no_bead_to_tail;
        let _: fn() -> &'static str = no_agent_to_tail;
        let _: fn() -> &'static str = no_session_to_tail;
        let _: fn() -> &'static str = pane_being_read;
        let _: fn(FailureKind) -> &'static str = pane_unreadable;
    }

    /// The band under a pane that cannot be read says what happened to the
    /// pane: gone and busy each in their own words, since one is a row to
    /// stop tailing and the other a wait, and the rest that it could not be
    /// read.
    ///
    /// The kinds are walked and which of the three words each gets is
    /// matched exhaustively, so a kind added to the enum has to be given
    /// words here before this compiles. `pane_unreadable` growing an arm for
    /// it is not that: an arm is not an assertion about what it says.
    #[test]
    fn the_pane_phrases_say_what_happened_to_the_pane() {
        for kind in every_failure_kind() {
            let words = match kind {
                FailureKind::Gone => "gone",
                FailureKind::Busy => "busy",
                FailureKind::Auth
                | FailureKind::Unavailable
                | FailureKind::NotInstalled
                | FailureKind::Unstartable
                | FailureKind::InstalledUnstartable
                | FailureKind::Parse
                | FailureKind::Unsupported
                | FailureKind::UnknownFlag
                | FailureKind::Pruned(_)
                | FailureKind::RateLimited
                | FailureKind::NoWindow
                | FailureKind::NoPane => "could not be read",
            };

            says(pane_unreadable(kind), words);
        }
    }

    /// The foot under a pane that would not come to the front names the pane
    /// and says why in words the reader can act on: open the window, give the
    /// terminal a pane, install the command.
    #[test]
    fn a_pane_not_brought_to_the_front_is_named_with_why() {
        for kind in every_failure_kind() {
            let why = match kind {
                FailureKind::Gone => "the pane has gone",
                FailureKind::NoWindow => "the herdr app's window is closed",
                FailureKind::NoPane => "no pane in the herdr app shows it",
                FailureKind::NotInstalled => "herdr-app is not installed",
                FailureKind::Busy
                | FailureKind::Auth
                | FailureKind::Unavailable
                | FailureKind::Unstartable
                | FailureKind::InstalledUnstartable
                | FailureKind::Parse
                | FailureKind::Unsupported
                | FailureKind::UnknownFlag
                | FailureKind::Pruned(_)
                | FailureKind::RateLimited => "asking herdr-app failed",
            };

            let said = said(&Said::NotFocused {
                pane: pane_key("t7"),
                why: RunFailure {
                    kind,
                    ..RunFailure::not_installed("herdr-app", "not there")
                },
            });

            assert_eq!(
                said,
                format!("t7 in default · not brought to the front: {why}")
            );
        }
    }

    #[test]
    fn every_phrase_says_something() {
        assert!(every_phrase()
            .iter()
            .all(|phrase| !phrase.trim().is_empty()));
    }

    /// An answer that would not parse is the one failure a reader can chase,
    /// and only if the line says which of the tracker's five reads answered
    /// it and where in that answer the parser stopped.
    #[test]
    fn an_answer_that_would_not_parse_says_which_read_broke_and_where() {
        let said = tracker_failure(&TrackerFailure::Parse(an_unreadable()));

        says(&said, "could not understand");
        says(&said, "bd list");
        says(&said, "expected a string");
        says(&said, "line 1 column 25");
    }

    #[test]
    fn every_project_behind_its_journal_is_named() {
        let named = |projects: &[&str]| {
            behind_the_journal(&projects.iter().map(ToString::to_string).collect::<Vec<_>>())
        };

        assert_eq!(
            named(&["dunwich"]),
            "the watcher has not read the latest writes to dunwich, \
             so what is said of it may be out of date"
        );
        assert_eq!(
            named(&["dunwich", "ferry"]),
            "the watcher has not read the latest writes to dunwich, ferry, \
             so what is said of them may be out of date"
        );
    }

    /// A failure `bdi` cannot place says which bd command failed and what bd
    /// said, because that is all its reader has to go on. It stays one line,
    /// whatever bd wrote.
    #[test]
    fn a_failure_bdi_cannot_place_says_the_command_and_what_bd_said() {
        let said = tracker_failure(&an_unplaced());

        says(&said, "cannot place");
        says(&said, "bd --readonly list --json");
        says(&said, "Error: the ledger is sealed (asked with <redacted>)");
        assert!(!said.contains('\n'), "{said:?}");
    }

    /// A tracker that did not answer is said as not answering, with the bd
    /// command and what bd said of it, which is the only thing that says
    /// how it did not answer.
    #[test]
    fn a_tracker_that_did_not_answer_says_so_with_the_command_and_what_bd_said() {
        assert_eq!(
            tracker_failure(&an_unanswered()),
            "the tracker did not answer · bd --readonly list --json · \
             Error: dial tcp 192.0.2.7:3306: i/o timeout"
        );
    }

    /// A bd the operating system would not start says which bd command it
    /// was and the system's error, which is the whole of its cause.
    #[test]
    fn a_bd_that_never_started_says_the_command_and_the_systems_error() {
        assert_eq!(
            tracker_failure(&an_unstarted()),
            "bd is installed but could not be started · bd --readonly list --json · \
             Permission denied (os error 13)"
        );
    }

    /// An environment command the system would not start says the system's
    /// error, which is the whole of what the reader has to go on.
    #[test]
    fn an_environment_command_that_never_started_says_the_systems_error() {
        assert_eq!(
            tracker_failure(&TrackerFailure::NoEnvironment {
                error: Some("Too many open files (os error 24)".to_string()),
            }),
            "could not set up this project's environment · nothing was read · \
             Too many open files (os error 24)"
        );
    }

    /// A failure `bdi` places says which bd command it failed on beside its
    /// kind, and nothing bd said.
    #[test]
    fn a_failure_bdi_places_says_the_command_it_failed_on() {
        let command = || Some("--readonly list --json".to_string());

        assert_eq!(
            tracker_failure(&TrackerFailure::Unavailable {
                command: command(),
                said: None,
                unanswered: false,
            }),
            "the tracker did not answer · bd --readonly list --json"
        );
        assert_eq!(
            tracker_failure(&TrackerFailure::Auth { command: command() }),
            "the tracker rejected the credential · bd --readonly list --json"
        );
    }

    /// The watcher's log names the project whose tracker it lost or got
    /// back, and says how it was lost in the words the screen uses.
    #[test]
    fn a_tracker_the_watcher_loses_and_gets_back_is_said_by_project() {
        let lost = an_unplaced();

        assert_eq!(
            tracker_reached("arkham", Some(&lost)),
            format!("arkham: {}", tracker_failure(&lost))
        );
        assert_eq!(
            tracker_reached("arkham", None),
            "arkham: the tracker answers again"
        );
        assert_eq!(
            tracker_reached("ark\nham\u{1b}[2J", None),
            r"ark\nham\u{1b}[2J: the tracker answers again"
        );
    }

    /// And nothing else says more than its kind.
    ///
    /// The redaction is why the phrases are written here at all: bd names the
    /// database and the SQL user it authenticated as whenever it refuses a
    /// credential, and it writes that on stderr — which is what a failing
    /// exit is classified from. An answer that would not parse is one case
    /// where nothing was on stderr to redact, because the run succeeded and
    /// what would not read is the tracker's own rows. A failure `bdi` cannot
    /// place is another, because its words are all the reader has, and the
    /// password was taken out of them before they were kept. A bd that never
    /// started is the last, because what it keeps is the operating system's
    /// error and nothing bd wrote.
    #[test]
    fn no_failure_says_more_than_its_kind_but_one_that_keeps_its_cause() {
        for failure in every_tracker_failure() {
            if matches!(
                failure,
                TrackerFailure::Parse(_)
                    | TrackerFailure::Unavailable { said: Some(_), .. }
                    | TrackerFailure::InstalledUnstartable { error: Some(_), .. }
            ) {
                continue;
            }
            assert_eq!(
                tracker_failure(&failure),
                redacted(&failure),
                "{failure:?} said more than the kind it was classified as"
            );
        }
    }

    /// A failure that named neither half says its kind alone, rather than a
    /// sentence with holes in it. Nothing in `bdi` builds one —
    /// `RunFailure::parse` fills both — so this is the degrade rather than a
    /// case the collector produces.
    #[test]
    fn a_parse_failure_that_named_nothing_still_says_its_kind() {
        let nothing_named = TrackerFailure::Parse(Unreadable::default());

        assert_eq!(
            tracker_failure(&nothing_named),
            redacted(&nothing_named),
            "a failure with nothing to add added punctuation"
        );
    }

    /// A reader who cannot tell which failure it is cannot act on it, so no
    /// two of them may read the same. Walked rather than counted in the
    /// name: a name saying how many there are goes stale without going red.
    #[test]
    fn every_tracker_failure_is_told_apart_from_the_rest() {
        let said: Vec<String> = every_tracker_failure()
            .map(|failure| tracker_failure(&failure))
            .collect();
        let mut distinct = said.clone();
        distinct.sort_unstable();
        distinct.dedup();

        assert_eq!(distinct.len(), said.len(), "{said:?}");
    }

    /// The three ways bd never ran leave the reader three different things to
    /// do: install bd, repair the bd or the directory that is there, or go
    /// and find out which of those it is. One phrase for them said none.
    #[test]
    fn a_bd_that_is_not_installed_is_told_apart_from_one_that_will_not_start() {
        says(
            redacted(&TrackerFailure::NotInstalled { command: None }),
            "not installed",
        );
        says(
            redacted(&TrackerFailure::Unstartable {
                command: None,
                error: None,
            }),
            "could not be started",
        );
        says(
            redacted(&TrackerFailure::InstalledUnstartable {
                command: None,
                error: None,
            }),
            "is installed but could not be started",
        );
    }

    /// Only the failure that established an installation may assert one.
    ///
    /// The weaker of the two is what a spawn the search could not reach
    /// comes to, and there `bdi` has looked for bd and been refused rather
    /// than found it — so a sentence claiming the machine has bd would send
    /// a reader who has never installed it hunting something that was never
    /// there. It is also the arm anything that cannot tell the two apart
    /// falls to, which is why the claim is the thing it does not make.
    #[test]
    fn only_a_bd_that_was_found_is_said_to_be_installed() {
        assert!(
            !redacted(&TrackerFailure::Unstartable {
                command: None,
                error: None
            })
            .contains("installed"),
            "a failure that established no installation asserted one: {}",
            redacted(&TrackerFailure::Unstartable {
                command: None,
                error: None
            })
        );
        says(
            redacted(&TrackerFailure::InstalledUnstartable {
                command: None,
                error: None,
            }),
            "installed",
        );
    }

    /// A bd that does not know a flag bdi uses is one the reader replaces,
    /// so the phrase says which bd would do — the floor README states, from
    /// the one place the code holds it.
    #[test]
    fn a_bd_that_does_not_know_a_flag_is_sent_to_the_floor() {
        let said = redacted(&TrackerFailure::UnknownFlag { command: None });

        says(said, "bd");
        says(said, "flag");
        says(said, &format!("bd {} or newer", bd_floor!()));
    }

    /// The one failure that is not about bd says so, because no bd ran. Every
    /// other phrase here sends the reader to bd — to install it, repair it,
    /// replace it, or go and find out which — and this one has to send them
    /// to their own configuration instead.
    #[test]
    fn a_project_with_no_environment_is_not_reported_as_a_fault_in_bd() {
        let said = redacted(&TrackerFailure::NoEnvironment { error: None });

        says(said, "environment");
        says(said, "nothing was read");
        assert!(
            !said.contains("bd is") && !said.contains("bd could"),
            "a project no bd was asked anything about was reported as bd's \
             failure: {said}"
        );
    }

    /// The other failure where no bd ran says so too. A credential command
    /// that would not run leaves the tracker unopened, so every sentence about
    /// bd or about the tracker would name a program that was never spoken to —
    /// and the two that a kind would pick here are the misleading ones: the
    /// usual failure falls through to `Unavailable`, *the tracker did not
    /// answer*, and one whose words match `REFUSAL` arrives as `Auth`, *the
    /// tracker refused the credential it was given*.
    #[test]
    fn a_project_whose_credential_command_will_not_run_is_not_reported_as_a_fault_in_bd() {
        let said = redacted(&TrackerFailure::NoCredential);

        says(said, "credential command");
        says(said, "nothing was read");
        assert!(
            !said.contains("bd is") && !said.contains("bd could"),
            "a project no bd was asked anything about was reported as bd's \
             failure: {said}"
        );
        assert!(
            !said.contains("the tracker"),
            "a tracker that was never opened was reported as having answered \
             or refused: {said}"
        );
    }

    /// And it names the setting the reader wrote rather than the program `bdi`
    /// picked to run it with. `sh -c` is `bdi`'s choice; `credential_command`
    /// is theirs, and it is the only one of the two they can go and edit.
    #[test]
    fn the_credential_failure_names_the_setting_rather_than_the_shell() {
        let said = redacted(&TrackerFailure::NoCredential);

        for program in ["sh ", "bash", "op", "pass"] {
            assert!(
                !said.contains(program),
                "the failure named {program}: {said}"
            );
        }
    }

    /// And it names no program. A project asks two ways — a command in
    /// config, an `.envrc` in its own directory — and only one of those has a
    /// program the reader wrote down; naming direnv for the other would be
    /// `bdi` reporting its own inference to somebody who never mentioned it.
    #[test]
    fn the_environment_failure_names_no_program() {
        let said = redacted(&TrackerFailure::NoEnvironment { error: None });

        for program in ["direnv", "nix", "mise", "sh "] {
            assert!(
                !said.contains(program),
                "the failure named {program}: {said}"
            );
        }
    }

    /// A tracker that answered and holds no such bead did nothing wrong, and
    /// the phrase must not send the reader to it.
    #[test]
    fn a_root_the_tracker_does_not_hold_is_told_apart_from_an_unreadable_answer() {
        assert_ne!(
            root_not_found(),
            redacted(&TrackerFailure::Parse(an_unreadable()))
        );
        assert!(root_not_found().contains("config"));
    }

    #[test]
    fn a_confirmed_agent_has_nothing_to_say() {
        assert_eq!(join_caveat(JoinSource::AgentPane), None);
    }

    /// No notice can be acted on without knowing which one it is: one says
    /// the agents are missing, another that the beads may be stale, and the
    /// third which of those the reader can put right by closing something.
    ///
    /// Both surfaces, because the foot gives up the long words for the brief
    /// ones under a narrow screen and a reader there needs them apart just
    /// as much.
    #[test]
    fn every_notice_is_told_apart_from_the_rest() {
        for said in [
            every_notice()
                .map(|fact| notice(&fact))
                .collect::<Vec<String>>(),
            every_notice()
                .map(|fact| brief_notice(&fact))
                .collect::<Vec<String>>(),
        ] {
            let mut distinct = said.clone();
            distinct.sort_unstable();
            distinct.dedup();

            assert_eq!(distinct.len(), said.len(), "{said:?}");
        }
    }

    /// The cause is what survives the cut, not the cost. A reader left with
    /// only *polled* has what the notice this one replaced already gave them,
    /// and still nothing to do about it.
    #[test]
    fn the_brief_words_keep_the_cause_and_give_up_the_cost() {
        let said = brief_notice(&Notice::AnotherBdiHadTheInboundChannel);

        assert!(said.contains("another bdi"), "{said}");
        assert!(
            columns(&[Span::raw(said.clone())])
                <= columns(&[Span::raw(brief_notice(&Notice::NoInboundChannel))]),
            "the brief words are what fit a forty-column foot: {said}"
        );
    }

    /// The reader is told which projects cost them reads of their own,
    /// because the remedy is in how those projects are configured, and the
    /// rest are read through the watcher.
    #[test]
    fn a_project_the_watcher_does_not_answer_for_is_named_as_read_here() {
        let one = Notice::UnansweredByTheWatcher(vec!["dunwich".to_string()]);
        let two = Notice::UnansweredByTheWatcher(vec!["dunwich".to_string(), "ferry".to_string()]);

        assert_eq!(
            notice(&one),
            "the watcher does not answer for dunwich · bdi reads it itself"
        );
        assert_eq!(
            notice(&two),
            "the watcher does not answer for dunwich, ferry · bdi reads them itself"
        );
        assert_eq!(brief_notice(&one), "reading dunwich itself");
        assert_eq!(brief_notice(&two), "reading dunwich, ferry itself");
    }

    /// The reader is told the rows are the watcher's last word, and when that
    /// stops being so.
    #[test]
    fn a_watcher_that_has_gone_is_said_to_be_down() {
        assert_eq!(
            notice(&Notice::WatcherDown),
            "the watcher is down · bdi reads for itself once it has been gone a minute"
        );
        assert_eq!(brief_notice(&Notice::WatcherDown), "watcher down");
    }

    #[test]
    fn an_agent_named_only_by_its_panes_free_text_is_marked_as_inferred() {
        assert_eq!(
            join_caveat(JoinSource::DisplayAgent),
            Some("inferred, not confirmed")
        );
    }

    #[test]
    fn a_failed_project_is_named_alongside_its_reason() {
        let said = failed_project(&FailedProject {
            project: "summit-works".into(),
            tracker: TrackerFailure::Auth { command: None },
        });

        says(&said, "summit-works");
        says(&said, "the tracker rejected the credential");
    }

    /// bdi-9vm: every claimed bead on a live screen read `claimed · no pane`
    /// while the panes it named were alive and working. Where the join refused
    /// a claim, the row says which refusal rather than reporting a dead agent.
    #[test]
    fn a_refused_claim_says_why_rather_than_that_there_is_no_pane() {
        let bare = anomaly(&Anomaly::OrphanClaim { refused: None });

        let outside = anomaly(&Anomaly::OrphanClaim {
            refused: Some(Conflict::PaneInAnotherProject {
                bead: key("smt-4kd3p.20"),
                pane: pane_key("wCM:pD"),
                pane_project: None,
            }),
        });
        assert_ne!(outside, bare);
        assert!(outside.contains("no configured project"), "{outside}");

        let elsewhere = anomaly(&Anomaly::OrphanClaim {
            refused: Some(Conflict::PaneInAnotherProject {
                bead: key("smt-4kd3p.20"),
                pane: pane_key("wCM:p9"),
                pane_project: Some("meadow".into()),
            }),
        });
        assert!(elsewhere.contains("meadow"), "{elsewhere}");

        let shared = anomaly(&Anomaly::OrphanClaim {
            refused: Some(Conflict::SeveralBeadsNameOnePane {
                pane: pane_key("wCM:p9"),
                caption: None,
                beads: vec![key("smt-4kd3p.20"), key("smt-4kd3p.1")],
            }),
        });
        assert!(shared.contains('2'), "{shared}");
        assert_ne!(shared, bare);
    }

    #[test]
    fn a_stale_claim_says_how_long_it_has_sat() {
        assert!(anomaly(&Anomaly::StaleClaim { days: 58 }).contains("58"));
    }

    /// A web page's row says every rule that fired as one sentence, in the
    /// same order whichever order the rules fired in.
    #[test]
    fn a_web_flag_says_every_rule_as_one_sentence() {
        let stale = Anomaly::StaleClaim { days: 58 };
        let orphan = Anomaly::OrphanClaim { refused: None };

        assert_eq!(flag(&[]), None);
        assert_eq!(
            flag(std::slice::from_ref(&stale)).as_deref(),
            Some("Claimed, untouched for 58 days")
        );
        assert_eq!(
            flag(std::slice::from_ref(&orphan)).as_deref(),
            Some("Claimed, no agent on it")
        );
        let both = Some("Claimed, untouched for 58 days, no agent on it");
        assert_eq!(flag(&[stale.clone(), orphan.clone()]).as_deref(), both);
        assert_eq!(flag(&[orphan, stale]).as_deref(), both);
        assert_eq!(
            flag(&[Anomaly::StalePane]).as_deref(),
            Some("Closed, but its pane is still open")
        );
    }

    /// A bead nobody watches says so on its own, and after what is wrong with
    /// its claim where something is.
    #[test]
    fn a_web_flag_says_nobody_watches_alone_and_after_a_claim() {
        assert_eq!(
            flag(&[Anomaly::Unwatched]).as_deref(),
            Some("Nobody watches it")
        );
        assert_eq!(
            flag(&[Anomaly::OrphanClaim { refused: None }, Anomaly::Unwatched]).as_deref(),
            Some("Claimed, no agent on it, and nobody watches it")
        );
    }

    /// A refused claim gives its reason on a web page in the terminal's words.
    #[test]
    fn a_web_flag_on_a_refused_claim_gives_the_terminals_reason() {
        let refused = Anomaly::OrphanClaim {
            refused: Some(Conflict::PaneInAnotherProject {
                bead: key("smt-4kd3p.20"),
                pane: pane_key("wCM:p9"),
                pane_project: Some("meadow".into()),
            }),
        };
        let terminal = anomaly(&refused);
        let reason = terminal.strip_prefix("claimed · ").expect("a claim");

        assert_eq!(
            flag(&[refused]).as_deref(),
            Some(format!("Claimed, {reason}").as_str())
        );
    }

    /// A web page's row says a run of finished beads by its count alone.
    #[test]
    fn a_web_run_of_finished_beads_says_its_count_alone() {
        assert_eq!(finished_run(13), "13 finished");
        assert_eq!(elided(13), "13 more finished beads with no agent");
    }

    /// The whole of what this sentence is for: the fold is shut over the
    /// beads, so the number is the only thing about them a reader gets.
    #[test]
    fn work_behind_a_shut_line_is_counted_rather_than_merely_admitted_to() {
        assert!(unfinished_beneath(7).contains('7'));
    }

    /// A reader who sees one project could think the others vanished, so the
    /// line names the project being read and the flag that reads the rest.
    #[test]
    fn a_scope_the_directory_chose_names_the_project_and_the_way_to_the_rest() {
        assert!(scoped_by_the_directory("summit-works").contains("summit-works"));
        assert!(all_projects_reads_the_rest().contains("--all-projects"));
    }

    /// Each reason a blocker is not drawn sends the reader somewhere
    /// different, so no two are said alike.
    #[test]
    fn each_reason_a_blocker_is_not_drawn_is_said_its_own_way() {
        let said: std::collections::BTreeSet<String> =
            every_unreachable().map(|why| unreachable(&why)).collect();

        assert_eq!(said.len(), every_unreachable().count(), "{said:#?}");
    }

    /// The projects a blocker may be in are named, for the reader to go and
    /// look.
    #[test]
    fn a_blocker_not_drawn_names_the_projects_it_may_be_in() {
        for why in every_unreachable() {
            let said = unreachable(&why);
            if let Unreachable::NotHeld { projects }
            | Unreachable::HeldBySeveral { projects }
            | Unreachable::NotRead { projects } = &why
            {
                for project in projects {
                    assert!(said.contains(project.as_str()), "{said:?}");
                }
            }
            if let Unreachable::HeldByUnread { project } = &why {
                assert!(said.contains(project.as_str()), "{said:?}");
            }
        }
    }

    #[test]
    fn one_of_a_thing_is_not_described_in_the_plural() {
        for said in [
            orphaned_dependency(1),
            cycle(1),
            elided(1),
            unfinished_beneath(1),
            agents_beneath(1),
            anomalies_beneath(1),
            failed_projects(1),
            conflicts(1),
            hidden_trees(1, 0),
            hidden_trees(1, 1),
            unattributed(1),
            unconfigured(1),
            anomaly(&Anomaly::StaleClaim { days: 1 }),
        ] {
            for plural in [
                "beads",
                "days",
                "projects",
                "trees",
                "panes",
                "conflicts",
                "agents",
            ] {
                assert!(!said.contains(plural), "{said}");
            }
        }
    }

    #[test]
    fn both_sides_of_a_disagreement_are_named() {
        let said = conflict(&Conflict::BeadAndPaneDisagree {
            bead: key("smt-4kd3p.20"),
            named_by_bead: pane_key("wCM:p9"),
            named_by_pane: pane_key("wCM:p6"),
        });

        assert!(said.contains("wCM:p9"), "{said}");
        assert!(said.contains("wCM:p6"), "{said}");
        assert!(said.contains("smt-4kd3p.20"), "{said}");
    }

    /// A contested pane is awarded to nobody, so nothing else on the screen
    /// says what it is working on — and that is the one thing that tells the
    /// live claim from the stale ones. It is said in the pane's own words:
    /// `bdi` reads no bead id out of it and picks no winner.
    #[test]
    fn a_contested_pane_says_what_it_is_working_on_in_its_own_words() {
        let said = conflict(&Conflict::SeveralBeadsNameOnePane {
            pane: pane_key("wCM:p9"),
            caption: Some("smt-4kd3p.1: rebuild the installer image".into()),
            beads: vec![key("smt-4kd3p.20"), key("smt-4kd3p.1")],
        });

        assert!(
            said.contains("smt-4kd3p.1: rebuild the installer image"),
            "{said}"
        );
        assert!(
            said.contains('\u{201c}'),
            "the pane's words are marked as its own: {said}"
        );
    }

    /// The sentence is cut from the right at the width it is drawn in, so the
    /// part that settles which claim is live has to come before the roll of
    /// claims, which is the part a reader can lose and still act.
    #[test]
    fn a_contested_panes_own_words_come_before_the_claims_on_it() {
        let said = conflict(&Conflict::SeveralBeadsNameOnePane {
            pane: pane_key("wCM:p9"),
            caption: Some("smt-4kd3p.1: rebuild the installer image".into()),
            beads: vec![key("smt-4kd3p.20"), key("smt-4kd3p.1")],
        });

        let words = said
            .find("rebuild the installer image")
            .expect("the pane's own words are in the sentence");
        let claims = said
            .find("claimed by")
            .expect("so is the roll of claims on it");

        assert!(words < claims, "{said}");
    }

    /// A pane herdr reports nothing about still contests, and the sentence
    /// says what it has rather than leaving an empty pair of quotes standing
    /// for words nobody wrote.
    #[test]
    fn a_contested_pane_with_nothing_to_say_is_described_without_it() {
        let said = conflict(&Conflict::SeveralBeadsNameOnePane {
            pane: pane_key("wCM:p9"),
            caption: None,
            beads: vec![key("smt-4kd3p.20"), key("smt-4kd3p.1")],
        });

        assert!(!said.contains('\u{201c}'), "{said}");
        assert!(said.contains("wCM:p9"), "{said}");
        assert!(said.contains('2'), "{said}");
    }

    /// A contested agent session is said as the agent, not the pane, because
    /// the key to clear is the session a bead names. Its pane is still named,
    /// with its own words, since that is where a reader goes to find the agent.
    #[test]
    fn a_contested_agent_session_names_its_pane_and_the_beads_claiming_it() {
        let said = conflict(&Conflict::SeveralBeadsNameOneAgentSession {
            agent_session: "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952".into(),
            pane: pane_key("wCM:p9"),
            caption: Some("rebuild the installer image".into()),
            beads: vec![key("smt-4kd3p.20"), key("smt-4kd3p.1")],
        });

        assert!(said.contains("agent session"), "{said}");
        assert!(said.contains("wCM:p9"), "{said}");
        assert!(
            said.contains("\u{201c}rebuild the installer image"),
            "{said}"
        );
        assert!(said.contains("claimed by 2 beads"), "{said}");
        assert!(said.contains("smt-4kd3p.1"), "{said}");
    }

    /// An agent session in several live panes is the mirror of a pane id in
    /// several sessions: the bead is named, and so is every pane holding it.
    #[test]
    fn an_agent_session_in_several_panes_names_the_bead_and_each_pane() {
        let said = conflict(&Conflict::AgentSessionInSeveralPanes {
            bead: key("smt-4kd3p.20"),
            agent_session: "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952".into(),
            panes: vec![pane_key("wCM:p9"), pane_key("wCM:p6")],
        });

        assert!(said.contains("smt-4kd3p.20"), "{said}");
        assert!(said.contains("agent session is in 2 panes"), "{said}");
        assert!(said.contains("wCM:p9"), "{said}");
        assert!(said.contains("wCM:p6"), "{said}");
    }

    /// A claim either session disagreement refused says so on its own row.
    #[test]
    fn a_claim_a_session_disagreement_refused_says_which() {
        let contested = anomaly(&Anomaly::OrphanClaim {
            refused: Some(Conflict::SeveralBeadsNameOneAgentSession {
                agent_session: "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952".into(),
                pane: pane_key("wCM:p9"),
                caption: None,
                beads: vec![key("smt-4kd3p.20"), key("smt-4kd3p.1")],
            }),
        });
        let held_twice = anomaly(&Anomaly::OrphanClaim {
            refused: Some(Conflict::AgentSessionInSeveralPanes {
                bead: key("smt-4kd3p.20"),
                agent_session: "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952".into(),
                panes: vec![pane_key("wCM:p9"), pane_key("wCM:p6")],
            }),
        });

        assert_eq!(contested, "claimed · 2 beads claim its agent session");
        assert_eq!(held_twice, "claimed · its agent session is in 2 panes");
    }

    /// A pane that went to another agent names the bead, the pane, the
    /// session the bead wrote and the one the pane holds.
    #[test]
    fn a_pane_holding_another_agent_session_names_both_sessions_and_the_pane() {
        let said = conflict(&Conflict::PaneHoldsAnotherAgentSession {
            bead: key("smt-4kd3p.20"),
            pane: pane_key("wCM:p9"),
            agent_session: "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952".into(),
            pane_agent_session: "e07b2d41-9c3a-4f58-8b16-3d9a0c7e4f25".into(),
        });

        assert_eq!(
            said,
            "summit-works · smt-4kd3p.20: its pane wCM:p9 in default holds agent session \
             e07b2d41-9c3a-4f58-8b16-3d9a0c7e4f25, not 5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"
        );
    }

    /// The bead's own row says why its claim has no pane.
    #[test]
    fn a_claim_refused_for_another_agent_session_in_its_pane_says_so() {
        let said = anomaly(&Anomaly::OrphanClaim {
            refused: Some(Conflict::PaneHoldsAnotherAgentSession {
                bead: key("smt-4kd3p.20"),
                pane: pane_key("wCM:p9"),
                agent_session: "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952".into(),
                pane_agent_session: "e07b2d41-9c3a-4f58-8b16-3d9a0c7e4f25".into(),
            }),
        });

        assert_eq!(said, "claimed · its pane holds another agent session");
    }

    /// A pane under no configured project has no project to name, and saying
    /// nothing at all there would read as a pane in the same project.
    #[test]
    fn a_pane_belonging_to_no_project_still_says_where_it_is() {
        let said = conflict(&Conflict::PaneInAnotherProject {
            bead: key("smt-4kd3p.20"),
            pane: pane_key("wCM:pD"),
            pane_project: None,
        });

        assert!(said.contains("wCM:pD"), "{said}");
        assert!(said.contains("no configured project"), "{said}");
    }

    /// A bead id alone does not name a bead: prefixes are per-tracker and
    /// uncoordinated, so the project travels with it.
    #[test]
    fn a_bead_is_named_by_its_project_and_its_id() {
        let said = bead_key(&key("smt-4kd3p.20"));

        assert!(said.contains("summit-works"), "{said}");
        assert!(said.contains("smt-4kd3p.20"), "{said}");
    }

    #[test]
    fn herdrs_own_states_are_read_verbatim() {
        assert_eq!(pane_state(&PaneStatus::Idle), "idle");
        assert_eq!(pane_state(&PaneStatus::Working), "working");
        assert_eq!(pane_state(&PaneStatus::Done), "done");
    }

    /// Three different things are called blocked — a bead's status, an unmet
    /// dependency, and a TTY prompt. Only the last of them is this one.
    #[test]
    fn a_pane_waiting_at_a_prompt_is_never_a_bare_blocked() {
        assert_ne!(pane_state(&PaneStatus::Blocked), "blocked");
        assert!(pane_state(&PaneStatus::Blocked).contains("prompt"));
    }

    #[test]
    fn a_state_herdr_invented_is_quoted_rather_than_swallowed() {
        let said = pane_state(&PaneStatus::Other("compacting".into()));

        assert!(said.contains("compacting"), "{said}");
        assert_ne!(said, "compacting");
    }

    #[test]
    fn a_status_bd_invented_is_quoted_rather_than_swallowed() {
        let said = unrecognised_status(&Status::Other("triage".into()))
            .expect("a status outside bd's own set is worth saying");

        assert!(said.contains("triage"), "{said}");
    }

    /// Each of the four names the key, because the key is the one thing that
    /// takes the reader to the config or the beads they have to change. They
    /// differ in what is missing, because each has a different repair.
    #[test]
    fn every_word_for_a_badge_that_fell_short_names_its_key() {
        let unfilled = undrawn(&Undrawn::Link {
            key: "delivery_pr".into(),
        });
        let unshortened = undrawn(&Undrawn::Short {
            key: "delivery_pr".into(),
        });
        let refused = unopenable_link("delivery_pr");
        let refused_short = unopenable_short("delivery_pr");

        let mut every = vec![&unfilled, &unshortened, &refused, &refused_short];
        for said in &every {
            assert!(said.contains("delivery_pr"), "{said}");
        }

        let said = every.len();
        every.sort_unstable();
        every.dedup();
        assert_eq!(said, every.len(), "two of the four read alike: {every:?}");
    }

    #[test]
    fn a_status_bd_already_has_a_glyph_for_needs_no_words() {
        for status in [
            Status::Open,
            Status::InProgress,
            Status::Blocked,
            Status::Closed,
            Status::Deferred,
            Status::Pinned,
            Status::Hooked,
        ] {
            assert_eq!(unrecognised_status(&status), None, "{status:?}");
        }
    }

    /// What a pane reported about itself, in herdr's order: who it says it
    /// is, then what it says it is doing. A half that is missing takes its
    /// separator with it, and nothing reported is nothing said.
    #[test]
    fn a_panes_report_is_its_display_agent_then_its_caption() {
        assert_eq!(
            pane_report(Some("bdi-3um.5"), Some("writing the parser")).as_deref(),
            Some("bdi-3um.5 · writing the parser")
        );
        assert_eq!(
            pane_report(Some("bdi-3um.5"), None).as_deref(),
            Some("bdi-3um.5")
        );
        assert_eq!(
            pane_report(None, Some("writing the parser")).as_deref(),
            Some("writing the parser")
        );
        assert_eq!(pane_report(None, None), None);
    }

    fn watching_agent(display_agent: Option<&str>, caption: Option<&str>) -> WatchingAgent {
        WatchingAgent {
            agent: "claude".to_string(),
            display_agent: display_agent.map(str::to_string),
            caption: caption.map(str::to_string),
        }
    }

    /// A watching agent is named by what herdr reports of it, as an
    /// unattributed pane is, and by herdr's name for the agent where its
    /// pane reports nothing.
    #[test]
    fn a_watching_agent_is_named_by_what_herdr_reports_of_it() {
        assert_eq!(
            watched_by(&watching_agent(Some("ferry crew"), Some("coiling rope"))),
            "watched by ferry crew · coiling rope"
        );
        assert_eq!(watched_by(&watching_agent(None, None)), "watched by claude");
    }

    #[test]
    fn watching_agents_herdr_reports_in_no_pane_are_counted() {
        assert_eq!(
            watched_unreported(1),
            "watched by 1 agent herdr reports in no pane"
        );
        assert_eq!(
            watched_unreported(2),
            "watched by 2 agents herdr reports in no pane"
        );
    }

    /// A bead the window holds whole is named and nothing more: there is
    /// nowhere else in it to be.
    #[test]
    fn the_title_of_a_bead_the_window_holds_whole_is_its_id() {
        assert_eq!(bead_window_title("dun-7.1", 0, 24, 24), "dun-7.1");
        assert_eq!(bead_window_title("dun-7.1", 0, 24, 9), "dun-7.1");
    }

    /// A bead taller than the window is named with the rows of it on the
    /// screen and how many there are in all, counted from one as a reader
    /// counts.
    #[test]
    fn the_title_of_a_bead_taller_than_the_window_says_how_far_down_it_the_reader_is() {
        assert_eq!(
            bead_window_title("dun-7.1", 0, 24, 61),
            "dun-7.1 \u{b7} 1\u{2013}24 of 61"
        );
        assert_eq!(
            bead_window_title("dun-7.1", 9, 24, 61),
            "dun-7.1 \u{b7} 10\u{2013}33 of 61"
        );
    }

    /// The last screenful stops at the last row of the bead rather than
    /// counting past it. The view stops there, so a title that ran on would
    /// be naming rows the window cannot be moved to.
    #[test]
    fn the_last_screenful_of_a_bead_is_counted_to_its_last_row() {
        assert_eq!(
            bead_window_title("dun-7.1", 37, 24, 61),
            "dun-7.1 \u{b7} 38\u{2013}61 of 61"
        );
    }

    /// A window with no room for a single row has shown the reader none of
    /// the bead, so there is no position to report.
    #[test]
    fn a_window_with_no_room_says_the_id_alone() {
        assert_eq!(bead_window_title("dun-7.1", 0, 0, 61), "dun-7.1");
    }

    #[test]
    fn a_view_heading_says_when_only_its_ready_beads_are_listed() {
        let view = |ready| Section::View {
            name: "to sign".into(),
            ready,
        };

        assert_eq!(section(&view(false), 5), "to sign · 5");
        assert_eq!(section(&view(true), 3), "to sign · ready · 3");
    }

    #[test]
    fn the_heading_over_the_beads_to_check_names_the_project_they_keep_to() {
        let checking = |project: Option<&str>| Section::ToCheck {
            project: project.map(str::to_string),
        };

        assert_eq!(section(&checking(None), 4), "To check · 4");
        assert_eq!(
            section(&checking(Some("harbour")), 1),
            "To check in harbour · 1"
        );
    }

    #[test]
    fn the_heading_over_the_beads_left_to_do_names_their_project() {
        let left = Section::LeftToDo {
            project: "harbour".to_string(),
        };

        assert_eq!(section(&left, 2), "harbour, left to do · 2");
    }

    #[test]
    fn a_heading_says_what_is_left_of_the_whole() {
        assert_eq!(left_of(1412, 3880), "1412 left of 3880");
    }

    /// A web page's form has a field for exactly the writes the terminal
    /// opens an entry for.
    #[test]
    fn a_write_has_a_field_on_the_page_where_it_is_given_words() {
        for write in [
            Write::Comment,
            Write::Close,
            Write::Reopen,
            Write::Respond,
            Write::Dismiss,
            Write::Defer,
            Write::Release,
            Write::Priority,
        ] {
            assert_eq!(words_for(write).is_some(), write.is_typed(), "{write:?}");
        }
    }
}
