//! What `bdi` puts on the alternate screen.
//!
//! `Shown` is the rows and the band beneath them, held apart from the
//! terminal because none of it needs a tty; `Screen` is the terminal, and
//! putting it back however the run ends is what its `Drop` is for. They are
//! one module because the drawing reaches into the rows it draws.

use std::collections::BTreeMap;
use std::io::{self, Stdout};
use std::mem::ManuallyDrop;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    enable_raw_mode, window_size, Clear, ClearType, EnterAlternateScreen,
};
use ratatui::layout::Rect;
use ratatui::{Frame, Terminal};

use crate::app::{Awaited, Focused, Looked};
use crate::clock;
use crate::collect::comments::{Commented, Comments};
use crate::collect::panes::{Answer, Panes};
use crate::collect::picture::{Fetched, Fetches};
use crate::collect::writes::{Writes, Wrote};
use crate::config::{self, Background, Config, Crop, Project};
use crate::model::join::BeadKey;
use crate::model::snapshot::{Node, Snapshot};
use crate::model::types::{Comment, PaneKey};
use crate::view::a2ui::picture::{Cell, Pictures};
use crate::view::a2ui::{self, Operated, Pressable, Pressed, Surface};
use crate::view::bindings::key_bindings;
use crate::view::draw::{Dated, TailBand};
use crate::view::forest::{self, Forest};
use crate::view::lines::Place;
use crate::view::offered;
use crate::view::phrase;
use crate::view::query::{Edited, Query};
use crate::view::row::Layout;
use crate::view::show::{self, Describing, Show, Step};
use crate::view::tail::{self, Tail};
use crate::view::unread::UnreadWrites;
use crate::view::{draw, Action, Edit, Freshness, Motion, Notch, Notice, Said, Typing, Write};

use super::clipboard;
use super::drive::{Landed, Showing, View};
use super::graphics;
use super::keys::{bead_key_rows, bindings, forest_key_rows};
use super::leaving;
use super::opener::{Opens, SystemOpener};
use super::pictured::Pictured;
use super::stillness::{Stillness, Watching};
use crate::app::due_after;
use crate::app::Reloaded;

/// What the config settles about the drawing, as one value read from it in
/// one place.
///
/// One value rather than a field each, because the reason a setting the
/// screen owns went on saying what the run started with was that there was
/// nowhere a fresh config was read for the screen at all. A key added to
/// `[tui]` or `[theme]` is read here or it is not read: the seam that carries
/// a reload hands over a `Config`, this is what the screen makes of one, and
/// the same call makes it at startup and after every edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Drawing {
    /// How long after the provider answers the pane on the band is asked for
    /// again.
    tail_every: Duration,
    /// The background the reader's terminal draws on, which decides the one
    /// treatment `bdi` composes itself.
    background: Background,
    /// How far one notch of the wheel moves the forest, and the bead window
    /// over it.
    notch: usize,
    /// Which cells a bead's row draws, and in what order.
    layout: Layout,
    /// Where the tail cuts each agent's screen.
    crops: config::Tail,
    /// The metadata key holding a bead's A2UI surface, which the bead window
    /// draws under the description. None draws no surface.
    surface_key: Option<String>,
}

impl Drawing {
    pub(super) fn to(cfg: &Config) -> Self {
        Self {
            tail_every: cfg.tui.tail_refresh(),
            background: cfg.theme.background,
            notch: cfg.tui.wheel_notch_lines,
            layout: cfg.row.clone(),
            crops: cfg.tail.clone(),
            surface_key: cfg.a2ui.surface_key.clone(),
        }
    }
}

/// How long a notice settled before the first collection is said at the foot.
///
/// Long enough that a reader who started `bdi` and turned to another window
/// is still shown it when they look back, and short enough that a session
/// left up all day is not spending a row on a fact that was settled before
/// anything was drawn.
const SETTLED_AT_STARTUP_STANDS_FOR: Duration = Duration::from_secs(60);

/// What a run settled about itself before its first collection, and when it
/// stops saying so.
///
/// Held apart from what stands by where it came from rather than by which
/// notice it is. Nothing rechecks these: the socket is asked for once for the
/// life of the run, so the answer holds whether or not the reader is still
/// being told, and only a clock can take it off.
struct Retiring {
    notices: Vec<Notice>,
    /// When they stop being said, or nothing where no clock will take them
    /// off: a run that settled nothing to say, and one whose retirement is
    /// further ahead than an instant can reach.
    at: Option<DateTime<Utc>>,
}

impl Retiring {
    fn settled(notices: Vec<Notice>, started: DateTime<Utc>) -> Self {
        Self {
            at: (!notices.is_empty())
                .then(|| due_after(started, SETTLED_AT_STARTUP_STANDS_FOR))
                .flatten(),
            notices,
        }
    }

    /// What they still say, which is nothing once they have retired.
    fn said(&self, now: DateTime<Utc>) -> &[Notice] {
        match self.at {
            Some(at) if at <= now => &[],
            _ => &self.notices,
        }
    }

    /// How long until they retire, or nothing where the foot will not change
    /// for them. Nothing rather than no time at all: a deadline that goes on
    /// falling due is a loop redrawing the same frame for ever.
    fn retires_in(&self, now: DateTime<Utc>) -> Option<Duration> {
        self.at
            .and_then(|at| (at - now).to_std().ok())
            .filter(|left| !left.is_zero())
    }
}

/// The forest on the alternate screen and the tail beneath it.
///
/// Held apart from the terminal that draws it because the terminal needs a
/// tty and none of this does.
struct Shown {
    forest: Forest,
    panes: Box<dyn Panes>,
    /// Where the terminal's clipboard is written: the terminal itself, by
    /// escape sequence, so the write travels the way every other byte `bdi`
    /// puts on the screen does and needs no program outside it.
    clipboard: Box<dyn io::Write>,
    tail: Tail,
    /// Whether the band is on the screen at all. Shown at every start: the
    /// reader's choice lasts the run and no longer.
    tail_band: TailBand,
    /// The pane the band on screen is about, so a selection moving within it
    /// does not spend a call on the provider for the answer already drawn.
    tailing: Option<PaneKey>,
    /// Where the band is with the pane read it is waiting on.
    reading: Reading,
    /// Whether that pane is polled, or waited on until it draws.
    stillness: Stillness,
    /// The whole of what the last read found, before any crop, or nothing
    /// where the pane could not be read.
    found: Option<Vec<String>>,
    /// What the last read of the pane was cut and sized to, and when it was
    /// answered.
    asked_for: Option<(u16, Option<Crop>)>,
    answered_at: Option<DateTime<Utc>>,
    /// How many of the pane's lines the band had room for on the last frame,
    /// which is how many a read asks for. The band's height follows the
    /// forest's, so the frame is what knows it.
    room: u16,
    /// What the config in force settles about the drawing.
    drawing: Drawing,
    /// When the pane on the band is next asked for, or nothing while a read
    /// of it is out, the band names no pane, or the interval is too long to
    /// reach. Armed by the answer that filled the band and disarmed by the
    /// ask it makes, as a project is.
    due: Option<DateTime<Utc>>,
    /// What the reader's last keystroke came to, said at the foot until their
    /// next key or click. Theirs and not the collector's: a collection landing
    /// a moment after the key would otherwise take the one line that says it
    /// fired off before anyone had read it.
    said: Option<Said>,
    /// The search prompt, while one is up.
    ///
    /// Held here and not on the forest for the reason the bead view's `Show`
    /// is: it is about a prompt over the rows, not about the rows. The loop
    /// holds that a prompt is up; this is what is in it.
    sought: Option<Prompt>,
    /// The entry taking a write's words, while one is up over the bead
    /// window.
    entry: Option<Entry>,
    /// Where a write from the bead window is handed to be made.
    writes: Box<dyn Writes>,
    /// The writes made from the bead window that no read of their bead has
    /// caught up with.
    unread: UnreadWrites,
    /// Where a link a press on a Button in the bead window gives is handed
    /// to be opened.
    opener: Box<dyn Opens>,
    /// Where the comments of the bead the window is on are asked for.
    comments: Box<dyn Comments>,
    /// The comments last read for the bead the window is on.
    read: Option<CommentsRead>,
    /// How many reads of comments bd has yet to answer. It answers them one
    /// at a time and in order, so only the answer to the last is the bead as
    /// it now stands.
    unanswered: usize,
    /// The projects the config in force names, which is where a write finds
    /// the tracker of the bead it is made to.
    projects: Vec<Project>,
    /// What the collection in flight is reading and when it was asked for,
    /// where one is running. Every project line it names says its own rows
    /// are about to be replaced, and the rest of the screen carries on saying
    /// how stale it is.
    ///
    /// The instant is what tells a collection under way from one that has
    /// stopped answering. It is stamped where the ask happens rather than
    /// here, because being told a collection is running is not the same as
    /// one having started, and only the loop knows which it is telling us.
    ///
    /// Held here rather than on the lines because it changes without the
    /// snapshot changing: a collection starts and ends between two
    /// flattenings, and the mark on a line it names turns several times
    /// inside one of them.
    collecting: Vec<Awaited>,
    /// The projects nothing has vouched for lately, held here for the reason
    /// `collecting` is: a project lapses between two snapshots.
    lapsed: Vec<String>,
    /// Where the bead view is looking, while one is up. Held here and not on
    /// the forest because it is about a window over the rows, not the rows.
    show: Show,
    /// The bead the view is on, so a collection that moves the selection off
    /// it can be told from one that leaves it there.
    ///
    /// The bead the window is showing rather than the one it was opened on:
    /// following a reference moves the selection, and a guard reading the
    /// bead a reader has left would take the window down on the very move
    /// they asked for.
    viewing: Option<Viewing>,
    /// The beads followed to reach the one the window is on, each with where
    /// the window was looking when it was left, most recent last.
    ///
    /// A place and not a key, because going back means the copy of the bead
    /// the reader was looking at, and a bead the forest draws under two
    /// parents is drawn twice. The `Show` beside it is what puts them back
    /// on the row they followed rather than at the top of the bead.
    trail: Vec<(Place, Show)>,
    /// What this run of `bdi` cannot do, said at the foot until it can. A
    /// config that will not reload joins and leaves as the file breaks and
    /// mends.
    ///
    /// Held here rather than beside the terminal: what the foot says is a
    /// fact about the view, and a fact nothing without a tty could reach
    /// would be a fact no test could either.
    standing: Vec<Notice>,
    /// What was settled before the first collection, said until it retires.
    at_startup: Retiring,
    /// The pictures the bead window draws.
    pictured: Pictured,
    /// The projects whose lines the last frame drew, or nothing before the
    /// first frame, where any of them may turn out to be on it.
    dated: Option<Dated>,
}

/// A bead the bead window is on, and when it came to it.
struct Viewing {
    bead: BeadKey,
    since: DateTime<Utc>,
    /// When the agents had last been listed as the window came to the bead. A
    /// clock put back since that listing has it read as made after `since`.
    listed_before: Option<DateTime<Utc>>,
}

impl Viewing {
    /// Whether agents last listed at `listed_at` have been listed since the
    /// window came to its bead. A clock put back leaves no telling when that
    /// was, so the window is taken to have come to it at `now`.
    fn has_agents_listed(&mut self, listed_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
        if now < self.since {
            self.since = now;
            self.listed_before = listed_at;
        }
        listed_at != self.listed_before && listed_at.is_some_and(|at| at >= self.since)
    }
}

/// Where the band under the forest is with the read it is waiting on.
///
/// At most one is ever out, so what a reader moving faster than the provider
/// answers costs is a run of answers dropped rather than a call per keystroke.
/// An answer is the answer to what was drawn when it was asked for, and what
/// is drawn moves on when the cursor lands on another pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reading {
    /// Nothing is out, so the pane the band names is the pane to ask for.
    Nothing,
    /// A read is out, and its answer is the answer to what is drawn.
    Outstanding,
    /// A read is out, and what is drawn moved on after it was asked. Its
    /// answer is the answer to nothing on the screen, so it is dropped and
    /// the pane the band names now is asked for in its place.
    Superseded,
}

impl Shown {
    #[allow(clippy::too_many_arguments)]
    fn of(
        snapshot: Snapshot,
        panes: Box<dyn Panes>,
        clipboard: Box<dyn io::Write>,
        writes: Box<dyn Writes>,
        opener: Box<dyn Opens>,
        comments: Box<dyn Comments>,
        projects: Vec<Project>,
        drawing: Drawing,
        at_startup: Vec<Notice>,
        started: DateTime<Utc>,
        fetches: Box<dyn Fetches>,
    ) -> Self {
        let mut forest = forest::flatten(snapshot);
        forest.laid_out_to(drawing.layout.clone());
        let mut shown = Self {
            tail: tail::tail(&forest),
            tailing: tail::target(&forest).pane().cloned(),
            tail_band: TailBand::Shown,
            forest,
            panes,
            clipboard,
            reading: Reading::Nothing,
            stillness: Stillness::MOVING,
            found: None,
            asked_for: None,
            answered_at: None,
            room: tail::LINES,
            drawing,
            due: None,
            said: None,
            sought: None,
            entry: None,
            writes,
            unread: UnreadWrites::default(),
            opener,
            comments,
            read: None,
            unanswered: 0,
            projects,
            // Nothing in flight until the loop says otherwise. A collection
            // is already running by the time this exists — the run asks for
            // one before it opens the screen — and it reaches this the way
            // every one after it does, through `collecting`.
            collecting: Vec::new(),
            lapsed: Vec::new(),
            show: Show::default(),
            viewing: None,
            trail: Vec::new(),
            standing: Vec::new(),
            at_startup: Retiring::settled(at_startup, started),
            pictured: Pictured::new(fetches),
            dated: None,
        };
        // Asked for here rather than waited for: the first frame is drawn on
        // the answer to this arriving, not on the provider getting round to it.
        shown.ask();
        shown
    }

    /// Take the terminal's answer to whether it draws pictures, reporting
    /// whether the screen has changed.
    fn draws_pictures(&mut self, draws: bool) -> bool {
        self.pictured.draws(draws)
    }

    /// Take what came of fetching a picture, reporting whether there is a
    /// picture to send.
    fn fetched(&mut self, fetched: Fetched) -> bool {
        self.pictured.fetched(fetched)
    }

    /// Take the terminal's word on whether it holds the picture sent it
    /// under `id`, reporting whether the screen has changed.
    fn holds_picture(&mut self, id: u32, holds: bool) -> bool {
        self.pictured.holds(id, holds)
    }

    /// Ask for each picture the bead window would draw and the terminal
    /// does not hold, where the window is up.
    fn want_pictures(&mut self, showing: Showing) {
        if !matches!(showing, Showing::Bead | Showing::Writing) {
            return;
        }
        let Some(node) = show::selected(&self.forest) else {
            return;
        };
        let surface_key = self.drawing.surface_key.as_deref();
        let touched = self.show.touched_into(node, surface_key);
        self.pictured
            .want(|held| show::wanted_pictures(node, surface_key, touched, held));
    }

    /// Say what the collection in flight is reading, or that none is,
    /// reporting whether the screen is any different for it.
    ///
    /// Being told again what it already says is not a change: a collection
    /// coming back with another waiting behind it names the same projects as
    /// often as not, and a redraw that puts the same frame back is a redraw
    /// for nothing. Nor is a read of a project whose mark is not on the
    /// screen, which is drawn when something puts the mark there.
    fn collecting(&mut self, awaited: &[Awaited]) -> bool {
        let changed = match &self.dated {
            None => self.collecting != awaited,
            Some(dated) => dated.shown.iter().any(|project| {
                let waited = |awaited| {
                    Awaited::longest_for(awaited, project)
                        .map(|read| (read.asked_at, read.patience))
                };
                waited(&self.collecting) != waited(awaited)
            }),
        };
        self.collecting = awaited.to_vec();
        changed
    }

    /// Say which projects nothing has vouched for lately, reporting whether
    /// the screen is any different for it — which being told again is not.
    fn lapsed(&mut self, projects: &[String]) -> bool {
        let changed = match &self.dated {
            None => self.lapsed != projects,
            Some(dated) => dated
                .shown
                .iter()
                .any(|project| self.lapsed.contains(project) != projects.contains(project)),
        };
        self.lapsed = projects.to_vec();
        changed
    }

    /// How long what is drawn goes on being true with nothing happening.
    ///
    /// The soonest deadline anything on the screen sets. The foot sets one
    /// where a notice settled at startup is still being said, and the rest
    /// are the project lines'. Each of them
    /// says two things — a mark, and how old its rows are — and a collection
    /// in flight does not silence the ages: they go on ticking under the mark
    /// that is turning, so a project read a moment ago is due a redraw well
    /// inside the frame.
    ///
    /// Only what the last frame shows sets one. A project whose line is off
    /// the screen, under a window or drawn nowhere has nothing on it to go
    /// stale, and whatever brings the line back is drawn for itself. A line
    /// too narrow for its age is due when the age next takes fewer columns,
    /// because it may fit then.
    ///
    /// Before the first frame there is nothing to ask that of, so every
    /// project read and every read outstanding counts.
    fn holds_for(&self, now: DateTime<Utc>) -> Option<Duration> {
        let read_at = &self.forest.snapshot().read_at;
        let ageing = read_at
            .iter()
            .filter(|(project, _)| {
                self.dated
                    .as_ref()
                    .is_none_or(|dated| dated.shown.contains(*project))
            })
            .filter_map(|(_, at)| Freshness::of(Some(*at), None, true, now));
        let turning = self
            .reads_shown()
            .into_iter()
            .filter_map(|awaited| Freshness::of(None, Some(awaited), true, now));
        let cramped = self
            .dated
            .iter()
            .flat_map(|dated| &dated.cramped)
            .filter_map(|project| phrase::shortens_in(*read_at.get(project)?, now));

        turning
            .chain(ageing)
            .filter_map(|how_fresh| phrase::holds_for(how_fresh, now))
            .chain(cramped)
            .chain(self.at_startup.retires_in(now))
            .min()
    }

    /// The reads the marks on the screen are about.
    fn reads_shown(&self) -> Vec<&Awaited> {
        match &self.dated {
            None => self.collecting.iter().collect(),
            Some(dated) => dated
                .shown
                .iter()
                .filter_map(|project| Awaited::longest_for(&self.collecting, project))
                .collect(),
        }
    }

    /// Whether the last frame shows when a project was read that `read_at`
    /// now dates to another instant.
    fn dates_moved(&self, read_at: &BTreeMap<String, DateTime<Utc>>) -> bool {
        let before = &self.forest.snapshot().read_at;
        self.dated.as_ref().is_none_or(|dated| {
            dated
                .shown
                .iter()
                .chain(&dated.cramped)
                .any(|project| before.get(project) != read_at.get(project))
        })
    }

    /// Date `project`'s rows as still current `as_of` then, reporting whether
    /// the screen has changed.
    fn vouched(&mut self, project: &str, as_of: DateTime<Utc>) -> bool {
        let is_dated = self
            .dated
            .as_ref()
            .is_none_or(|dated| dated.shown.contains(project) || dated.cramped.contains(project));
        let date_moved = self.forest.date(project, as_of);
        let caught_up = self.caught_up();
        date_moved && is_dated || caught_up
    }

    /// Take word that the agents were looked at with nothing drawn having
    /// moved, reporting whether the screen has changed. A read of the bead's
    /// comments that failed is asked for again, as a collection has it.
    fn looked(&mut self, looked: Looked) -> bool {
        self.forest.agents_listed(looked.agents_listed_at);
        self.read_comments();
        self.settle_release()
    }

    /// Everything this run has to say about itself, in the order the foot
    /// should give it up: what was settled at startup, and then what stands.
    fn says(&self, now: DateTime<Utc>) -> Vec<Notice> {
        self.at_startup
            .said(now)
            .iter()
            .chain(&self.standing)
            .cloned()
            .collect()
    }

    /// Put the band on whatever the selection is on now, and ask the provider for
    /// the pane where it is on one.
    ///
    /// Whatever the provider is already answering was asked for the band this
    /// replaces, so it is superseded here, and a read the band it replaces
    /// was due is not due any more.
    fn retail(&mut self) {
        self.tailing = tail::target(&self.forest).pane().cloned();
        self.tail = tail::tail(&self.forest);
        self.leave_the_pane();
        if self.reading == Reading::Outstanding {
            self.reading = Reading::Superseded;
        }
        self.due = None;
        self.ask();
    }

    /// Be done with the pane that was on the band.
    fn leave_the_pane(&mut self) {
        if self.stillness.is_waited_on() {
            self.panes.unwatch();
        }
        self.panes.done_reading();
        self.stillness = Stillness::MOVING;
        self.found = None;
    }

    /// Ask the provider for the pane the band is waiting on, where it is
    /// waiting on one and it has not been asked already.
    ///
    /// A reader holding an arrow key down moves faster than a slow provider
    /// answers, so every answer arrives about a screen they have already left
    /// and is dropped; the band goes on naming the pane it is waiting for
    /// until the cursor rests long enough for one answer to land. That is the
    /// trade the bound is spent on: the tail can fall behind the selection,
    /// and the keyboard never does.
    fn ask(&mut self) {
        if self.reading != Reading::Nothing || self.tail_band == TailBand::Hidden {
            return;
        }
        let Tail::Reading { pane } = &self.tail else {
            return;
        };
        self.read(pane.clone());
    }

    /// Ask for the pane on the band again where its interval is up. The
    /// rows on the band stand until the answer lands: a band that said it
    /// was reading the pane every time it did would say nothing else.
    fn reread(&mut self, now: DateTime<Utc>) {
        if self.rereads_in(now) != Some(Duration::ZERO) {
            return;
        }
        if let Some(pane) = self.tailing.clone() {
            self.read(pane);
        }
    }

    /// Ask the provider for a pane. Nothing is due while the answer is on its
    /// way;
    /// what arms the next read is that answer landing.
    fn read(&mut self, pane: PaneKey) {
        let (rows, crop) = self.asks_for(&pane);
        self.panes.read(&pane, rows);
        self.asked_for = Some((rows, crop));
        self.reading = Reading::Outstanding;
        self.due = None;
    }

    /// How many rows a read of `pane` asks for now, and where they are cut.
    fn asks_for(&self, pane: &PaneKey) -> (u16, Option<Crop>) {
        let crop = self.crop_for(pane);
        (tail::rows_to_read(crop, self.room), crop)
    }

    /// Whether the band has grown, or its pane is cut elsewhere, since the
    /// read it is drawn from. A polled pane is read again within the interval
    /// anyway, and one being waited on may draw nothing for an hour.
    fn outgrown(&self) -> bool {
        self.stillness.is_waited_on()
            && self
                .tailing
                .as_ref()
                .is_some_and(|pane| self.asked_for != Some(self.asks_for(pane)))
    }

    /// Where the reader has the tail cut the screen of the agent in `pane`,
    /// where they gave that agent a crop and the provider named the agent.
    fn crop_for(&self, pane: &PaneKey) -> Option<Crop> {
        let agent = self.forest.snapshot().agents.agent_in(pane)?;
        self.drawing.crops.crop_for(agent)
    }

    /// How long until the pane on the band is asked for again, or nothing
    /// where it is not going to be: no pane on the band, a read still out,
    /// or an interval too long to reach.
    fn rereads_in(&self, now: DateTime<Utc>) -> Option<Duration> {
        if self.reading != Reading::Nothing {
            return None;
        }
        let due = self.due?;
        if self.outgrown() {
            return Some(Duration::ZERO);
        }
        Some((due - now).to_std().unwrap_or(Duration::ZERO))
    }

    /// Take what a check of the config file found, reporting whether the
    /// screen is any different for it.
    ///
    /// The notice is about whether the file loaded, and nothing else: a read
    /// that brought a config identical to the one in force is a read that
    /// worked, and takes the notice off exactly as one bringing a new config
    /// does. Tying it to whether the config *changed* would leave a reader
    /// who undid a broken edit looking at a foot that still said their
    /// config was broken, with no edit left that would clear it but one
    /// changing the config to something they did not want.
    fn reloaded(&mut self, reloaded: Reloaded<'_>, now: DateTime<Utc>) -> bool {
        let (broken, redrawn) = match reloaded {
            Reloaded::Untouched => return false,
            Reloaded::Unchanged => (false, false),
            Reloaded::Fresh(written) => {
                self.projects.clone_from(&written.projects);
                (false, self.draws_to(Drawing::to(written), now))
            }
            Reloaded::Broken => (true, false),
        };
        let said = self.standing.contains(&Notice::ConfigWouldNotReload);
        if said == broken {
            return redrawn;
        }
        if broken {
            self.standing.push(Notice::ConfigWouldNotReload);
        } else {
            self.standing
                .retain(|notice| *notice != Notice::ConfigWouldNotReload);
        }
        true
    }

    /// Take what the inbound channel says of the connections it takes, which
    /// is why it stopped or nothing where it takes them again, reporting
    /// whether the screen is any different for it.
    fn taking(&mut self, stopped: Option<String>) -> bool {
        let standing = self.standing.len();
        self.standing
            .retain(|notice| !matches!(notice, Notice::ReportsNotTaken(_)));
        let taken_off = self.standing.len() != standing;
        match stopped {
            Some(why) => {
                self.standing.push(Notice::ReportsNotTaken(why));
                true
            }
            None => taken_off,
        }
    }

    /// Draw to what the config the reader has just written settles, reporting
    /// whether the screen is any different for it.
    ///
    /// The whole value is compared rather than the one field a frame shows.
    /// What is drawn was drawn to the settings that stood before, so a screen
    /// under different ones is a screen that may say something else — and a
    /// rule naming the settings a redraw is worth is a rule that has to be
    /// added to for every key, which is the shape this bead exists to stop.
    ///
    /// The interval starts again from the check that found it, where the band
    /// is waiting on one. A due date left where the interval it was worked
    /// out from used to be is a reader who shortens the interval and waits
    /// out the one they replaced — which is the edit doing nothing, for as
    /// long as the old interval says.
    fn draws_to(&mut self, drawing: Drawing, now: DateTime<Utc>) -> bool {
        if self.drawing == drawing {
            return false;
        }
        self.drawing = drawing;
        self.forest.laid_out_to(self.drawing.layout.clone());
        if self.due.is_some() {
            self.due = due_after(now, self.drawing.tail_every);
        }
        true
    }

    /// Take what the provider said, reporting whether the screen is any different
    /// for it.
    fn tailed(&mut self, answer: Answer, now: DateTime<Utc>) -> bool {
        match answer {
            Answer::Read { pane, read } => {
                let superseded = self.reading == Reading::Superseded;
                self.reading = Reading::Nothing;
                if superseded {
                    self.ask();
                    return false;
                }
                let crop = self.crop_for(&pane);
                // Judged before the crop: the provider says each time any of
                // the pane draws.
                let found = read.as_ref().ok().cloned();
                let moving = found.is_none() || found != self.found;
                self.found = found;
                let read = tail::read(pane, read, crop);
                let changed = read != self.tail;
                self.tail = read;
                self.answered_at = Some(now);
                let (watching, after) = self.stillness.read(moving, self.drawing.tail_every);
                match (watching, &self.tailing) {
                    (Watching::Begins, Some(pane)) => self.panes.watch(pane),
                    (Watching::Ends, _) => self.panes.unwatch(),
                    _ => {}
                }
                self.due = due_after(now, after);
                changed
            }
            Answer::Drew { pane } => {
                let out = self.reading != Reading::Nothing;
                let answered = self.answered_at.unwrap_or(now);
                let polled = due_after(answered, self.drawing.tail_every);
                let within = polled.is_none_or(|polled| now < polled);
                if self.tailing.as_ref() == Some(&pane) && self.stillness.drew(out, within) {
                    self.due = polled;
                }
                false
            }
            Answer::Unwatched { pane } => {
                if self.tailing.as_ref() == Some(&pane) && self.stillness.is_waited_on() {
                    self.stillness = Stillness::Unsaid;
                    if self.reading == Reading::Nothing {
                        self.due = due_after(now, self.drawing.tail_every);
                    }
                }
                false
            }
            // A focus that worked is its own report: the pane is in front of
            // the reader. A refusal is said at the foot rather than on the
            // tail, whose next read of a pane still running would take it off.
            // The press that asked emptied the foot, so an answer on it now
            // came after that press and stays.
            Answer::Focused { pane, focused } => match focused {
                Err(why)
                    if matches!(
                        self.said,
                        None | Some(Said::CommentsNotRead(_) | Said::NotFocused { .. })
                    ) =>
                {
                    self.said = Some(Said::NotFocused { pane, why });
                    true
                }
                Ok(()) | Err(_) => false,
            },
        }
    }

    /// Hide the band, or bring it back with a fresh read of the selected pane.
    ///
    /// Nothing reads the pane while the band is hidden, since nothing would be
    /// drawn from the read. So hiding supersedes a read already out and
    /// disarms the next one, and `ask` asks for nothing until the band is
    /// back. Coming back is `retail`: the rows the band held when it went are
    /// as old as the hiding, and the band says it is reading until the answer
    /// lands.
    fn toggle_tail(&mut self) {
        match self.tail_band {
            TailBand::Shown => {
                self.tail_band = TailBand::Hidden;
                if self.reading == Reading::Outstanding {
                    self.reading = Reading::Superseded;
                }
                self.due = None;
                self.leave_the_pane();
            }
            TailBand::Hidden => {
                self.tail_band = TailBand::Shown;
                self.retail();
            }
        }
    }

    /// Follow the selection, where it has left the pane the tail is showing.
    fn follow(&mut self) {
        if tail::moved_on(&self.forest, self.tailing.as_ref()) {
            self.retail();
        }
    }

    /// Report a selection that may have moved, taking the tail with it where
    /// it did. Every way of moving the selection goes through here, so no
    /// route to it can leave the tail behind showing another bead's pane.
    fn moved(&mut self, changed: bool) -> bool {
        if changed {
            self.follow();
        }
        changed
    }

    /// Put the selection on one line of the forest.
    fn select(&mut self, at: usize) -> bool {
        let changed = self.forest.select_line(at);
        self.moved(changed)
    }

    /// Put the selection on the line the forest drew on one row of `screen`.
    ///
    /// Which line a row holds is a fact about the frame rather than about the
    /// click — the bands divide the screen, and the forest scrolls under its
    /// own — so the geometry is asked here, where the forest is, and the
    /// screen is all the terminal has to say about it.
    ///
    /// The forest is fitted to the band the click was measured against rather
    /// than left on the last frame's, so a pointer is answered for the screen
    /// it pointed at whatever has been drawn since.
    fn clicked(&mut self, screen: Rect, row: u16) -> bool {
        let bands = draw::regions(screen, self.forest.lines().len(), self.tail_band);
        self.forest.fit(bands.forest.height as usize);

        match draw::line_at(
            bands.forest,
            self.forest.from(),
            self.forest.lines().len(),
            row,
        ) {
            Some(at) => self.select(at),
            // The tail is an echo of a pane and the key row is a legend.
            // Neither holds anything the selection could sit on, and a row
            // past the last line of the forest holds nothing at all.
            None => false,
        }
    }

    /// Press the Button of the bead's A2UI surface the bead window drew at
    /// one point of `screen`, or go to the bead named by the reference it
    /// drew on that row, saying what the click came to. A press is `Enter`
    /// with the ring put on the Button, as a follow is.
    ///
    /// A click that follows is `Enter` on the ring with the ring put where
    /// the pointer is, rather than a second way to the same bead: what the
    /// window keeps to come back to is kept by that one path, and a second
    /// would have to remember to. Which is also why the ring goes back where
    /// it was when the bead turns out not to be one the forest can reach —
    /// the reader pointed at it and arrived nowhere, and a ring left sitting
    /// on it would be a move they never asked for.
    ///
    /// While a Modal is open, a click on anything outside its content only
    /// closes it, as a click on the page's overlay does.
    fn clicked_bead(&mut self, screen: Rect, column: u16, row: u16) -> Landed {
        let mentioned = show::selected(&self.forest)
            .map(|node| show::mentioned(&self.forest, node))
            .unwrap_or_default();
        let landed = show::selected(&self.forest).map(|node| {
            show::drawn_at(
                screen,
                node,
                Describing::of(
                    node,
                    self.drawing.surface_key.as_deref(),
                    self.pictured.held(),
                    self.show
                        .touched_into(node, self.drawing.surface_key.as_deref()),
                    self.show.words(&node.key()),
                ),
                self.unread.of(node),
                &mentioned,
                comments_on(self.read.as_ref(), node),
                show::fraction(&self.forest),
                &self.show,
                (column, row),
                &|related| show::followable(&self.forest, related),
            )
        });
        if let Some(modal) = self.open_modal() {
            let behind = match &landed {
                Some(show::Drawn::Control(show::Control::Surface(pressed))) => {
                    !inside(&modal, MODAL_CONTENT, pressed)
                }
                Some(show::Drawn::Control(_) | show::Drawn::Related(_) | show::Drawn::Beyond) => {
                    true
                }
                Some(show::Drawn::Page) | None => false,
            };
            if behind {
                self.close_a_modal();
                return Landed::Pressed;
            }
        }
        let on = match landed {
            Some(show::Drawn::Control(control)) => {
                self.show.stand_on(control);
                self.press();
                return Landed::Pressed;
            }
            Some(show::Drawn::Related(id)) => id.to_string(),
            Some(show::Drawn::Page) => return Landed::Nothing,
            // A selection on no bead has no page either, and the window is
            // drawn from the selection: there is nothing on the screen for
            // the click to be about.
            Some(show::Drawn::Beyond) | None => return Landed::Away,
        };

        let was = self.show.clone();
        self.show.go_to(&on);
        if self.follow_related() {
            Landed::Followed
        } else {
            self.show = was;
            Landed::Nothing
        }
    }

    /// Take what the foot said back off it, reporting whether it said
    /// anything. The reader's next press is what takes it off, whatever the
    /// press turns out to mean — it was feedback on a keystroke, not a fact
    /// about the screen.
    ///
    /// While the prompt is up the foot is the prompt's, so nothing said is on
    /// it to take. What the search has come to is kept for when Enter gives
    /// the foot back.
    fn pressed(&mut self) -> bool {
        self.sought.is_none() && self.entry.is_none() && self.said.take().is_some()
    }

    /// Take one keystroke into the search prompt, reporting whether the screen
    /// has changed.
    ///
    /// Enter on an empty prompt asks for nothing, so it says nothing: a reader
    /// who opened the prompt and changed their mind has pressed the other way
    /// out of it, and an answer about the empty id would be an answer to a
    /// question nobody put.
    ///
    /// Every edit that changes the query is a search step, so the selection
    /// moves as the reader types, as vim's does with `incsearch`. One that
    /// only moves the cursor redraws the prompt and searches nothing. Enter
    /// leaves the selection where the last step put it, and Esc puts the
    /// forest back as it stood when the prompt went up.
    fn typing(&mut self, typing: Typing) -> bool {
        if self.entry.is_some() {
            return self.typing_words(typing);
        }
        let Some(prompt) = self.sought.as_mut() else {
            return false;
        };
        match typing {
            Typing::Edit(edit) => match prompt.query.edit(edit) {
                Edited::Changed => self.seek(),
                Edited::Moved => true,
                Edited::Nothing => false,
            },
            Typing::NextMatch | Typing::PreviousMatch => {
                !prompt.query.typed().is_empty() && self.step_match(typing == Typing::NextMatch)
            }
            Typing::Abandoned => {
                if let Some(prompt) = self.sought.take() {
                    self.forest.restore(&prompt.origin);
                }
                self.said = None;
                self.moved(true)
            }
            Typing::Sought => {
                self.sought = None;
                true
            }
        }
    }

    /// Put a paste into the prompt at the cursor and search once for what
    /// the prompt then holds.
    ///
    /// The prompt is one line and no id has a control character in it, so
    /// the line break a copied line usually ends in is left out.
    fn pasted(&mut self, text: &str) -> bool {
        if let Some(entry) = self.entry.as_mut() {
            return typed_in(&mut entry.query, &one_line(text));
        }
        let Some(prompt) = self.sought.as_mut() else {
            return false;
        };
        typed_in(&mut prompt.query, text) && self.seek()
    }

    /// Take one keystroke into the entry: Enter makes the write with what was
    /// typed, and Esc takes the entry down with nothing written.
    fn typing_words(&mut self, typing: Typing) -> bool {
        let Some(entry) = self.entry.as_mut() else {
            return false;
        };
        match typing {
            Typing::Edit(edit) => entry.query.edit(edit) != Edited::Nothing,
            Typing::NextMatch | Typing::PreviousMatch => false,
            Typing::Abandoned => {
                self.entry = None;
                true
            }
            Typing::Sought => {
                match self.entry.take() {
                    Some(Entry {
                        takes: Takes::Words(Write::Respond),
                        bead,
                        query,
                    }) => {
                        self.show
                            .keep_words(bead.clone(), query.typed().to_string());
                        self.send(bead);
                    }
                    Some(Entry {
                        takes: Takes::WordsToKeep,
                        bead,
                        query,
                    }) => self.show.keep_words(bead, query.typed().to_string()),
                    Some(Entry {
                        takes: Takes::Words(write),
                        bead,
                        query,
                    }) => {
                        let typed = query.typed().trim().to_string();
                        if typed.is_empty() && write.needs_words() {
                            let why = phrase::NOTHING_TYPED.to_string();
                            self.said = Some(Said::NotWritten { bead, write, why });
                        } else {
                            self.make(bead, write, typed);
                        }
                    }
                    Some(Entry {
                        takes: Takes::Value { input, stored, .. },
                        bead,
                        query,
                    }) => self.enter_value(&bead, &stored, &input, query.typed()),
                    None => {}
                }
                true
            }
        }
    }

    /// Start a write to the bead the window is on, reporting whether the
    /// screen has changed: a write given words opens the entry for them, and
    /// any other is made at once. A write the bead does not take, as the
    /// bead stands at the press, is not started.
    ///
    /// A response is not started where the bead's A2UI surface answers for
    /// itself, and the foot says why.
    ///
    /// A release names the holder of the claim, so that bd refuses it should
    /// the claim have changed hands since.
    fn begin(&mut self, write: Write) -> bool {
        let Some(node) = show::selected(&self.forest) else {
            return false;
        };
        if !self.unread.of(node).takes(write, node) {
            return false;
        }
        let bead = BeadKey {
            project: node.project.clone(),
            id: node.id.clone(),
        };
        if let Some(holder) = offered::released_from(node).filter(|_| write == Write::Release) {
            return self.make(bead, write, holder.to_string());
        }
        if write == Write::Respond && self.answers_for_itself(node) {
            self.refuse_a_response(bead);
            return true;
        }
        if write.is_typed() {
            let query = if write == Write::Respond {
                Query::holding(self.show.words(&bead))
            } else {
                Query::default()
            };
            self.entry = Some(Entry {
                takes: Takes::Words(write),
                bead,
                query,
            });
            return true;
        }
        self.make(bead, write, String::new())
    }

    /// Respond to `bead` with the words the reader has typed and every value
    /// in its A2UI surface, choosing none of its Buttons, or say that there
    /// is nothing to send. Where a collection has brought the bead a surface
    /// that answers for itself, the words are kept and not sent.
    fn send(&mut self, bead: BeadKey) {
        let drawn = self
            .forest
            .snapshot()
            .node(&bead)
            .and_then(|node| self.drawn_surface(node));
        if drawn.as_ref().is_some_and(Surface::answers_for_itself) {
            self.refuse_a_response(bead);
            return;
        }
        let inputs = drawn.map(|surface| surface.inputs()).unwrap_or_default();
        match a2ui::sent(self.show.words(&bead), &inputs) {
            Some(given) => {
                self.make(bead, Write::Respond, given);
            }
            None => {
                self.said = Some(Said::NotWritten {
                    bead,
                    write: Write::Respond,
                    why: phrase::NOTHING_TYPED.to_string(),
                });
            }
        }
    }

    /// `node`'s A2UI surface as the window draws it, where it draws one.
    fn drawn_surface(&self, node: &Node) -> Option<Surface> {
        let surface_key = self.drawing.surface_key.as_deref();
        show::drawn_surface(
            node,
            surface_key,
            self.show.touched_into(node, surface_key),
            self.pictured.held(),
            &self.show,
        )
    }

    /// Whether the window draws `node` an A2UI surface with a Button that
    /// answers it, which leaves the window no answer of its own to offer.
    fn answers_for_itself(&self, node: &Node) -> bool {
        self.drawn_surface(node)
            .is_some_and(|surface| surface.answers_for_itself())
    }

    /// Say that `bead` is answered by its A2UI surface's Buttons alone.
    fn refuse_a_response(&mut self, bead: BeadKey) {
        self.said = Some(Said::NotWritten {
            bead,
            write: Write::Respond,
            why: phrase::ANSWERED_BY_ITS_BUTTONS.to_string(),
        });
    }

    /// Hand a write to the tracker of the project its bead is in, saying it
    /// is under way, or say why there is none to hand it to.
    fn make(&mut self, bead: BeadKey, write: Write, given: String) -> bool {
        let Some(project) = self
            .projects
            .iter()
            .find(|project| project.name == bead.project)
        else {
            let why = phrase::not_configured(&bead.project);
            self.said = Some(Said::NotWritten { bead, write, why });
            return true;
        };
        self.unread.handed(bead.clone(), write);
        self.writes.write(project, bead.clone(), write, given);
        self.said = Some(Said::Writing { bead, write });
        true
    }

    /// Ask for the comments of the bead the window is on, where it has some
    /// and none were asked for since its comment count or last update moved.
    ///
    /// The comments already read for it stay drawn until the new ones land.
    fn read_comments(&mut self) {
        if !self.bead_still_shown() {
            return;
        }
        let Some(node) = show::selected(&self.forest) else {
            return;
        };
        let (bead, count) = (node.key(), show::comment_count(node));
        let at = (count, node.updated_at);
        if count == 0 {
            self.read = None;
            self.read_after_all(bead);
            return;
        }
        if self
            .read
            .as_ref()
            .is_some_and(|read| read.bead == bead && read.at == Some(at))
        {
            return;
        }
        let Some(project) = self
            .projects
            .iter()
            .find(|project| project.name == bead.project)
        else {
            return;
        };
        self.comments.read(project, bead.clone());
        self.unanswered += 1;
        let comments = match self.read.take() {
            Some(read) if read.bead == bead => read.comments,
            _ => Vec::new(),
        };
        self.read = Some(CommentsRead {
            bead,
            at: Some(at),
            comments,
        });
    }

    /// Take what bd answered to a read of a bead's comments, reporting
    /// whether the screen has changed. An answer to a read asked for again
    /// since, or for a bead the window has left, is dropped. A read bd
    /// refused leaves the comments already read where they are, is said at
    /// the foot unless the foot is saying what the reader did, and is asked
    /// for again on the next collection or look at the agents.
    fn commented(&mut self, commented: Commented) -> bool {
        self.unanswered = self.unanswered.saturating_sub(1);
        if self.unanswered > 0 {
            return false;
        }
        let Some(read) = self
            .read
            .as_mut()
            .filter(|read| read.bead == commented.bead)
        else {
            return false;
        };
        match commented.read {
            Ok(comments) => {
                let changed = read.comments != comments;
                read.comments = comments;
                self.read_after_all(commented.bead) || changed
            }
            Err(_) => {
                read.at = None;
                if matches!(self.said, None | Some(Said::CommentsNotRead(_))) {
                    self.said = Some(Said::CommentsNotRead(commented.bead));
                }
                true
            }
        }
    }

    /// Take back what the foot says of `bead`'s comments not being read,
    /// now that there are none left unread, reporting whether it said so.
    fn read_after_all(&mut self, bead: BeadKey) -> bool {
        let unread = self.said == Some(Said::CommentsNotRead(bead));
        if unread {
            self.said = None;
        }
        unread
    }

    /// Say what bd answered to a write.
    fn wrote(&mut self, wrote: &Wrote) -> bool {
        let (bead, write) = (wrote.bead.clone(), wrote.write);
        self.unread
            .answered(&bead, write, wrote.refused.is_some(), wrote.at);
        self.caught_up();
        if wrote.refused.is_none() && matches!(write, Write::Respond | Write::Dismiss) {
            self.show.forget_words(&bead);
        }
        self.said = Some(match &wrote.refused {
            None => Said::Written { bead, write },
            Some(why) => Said::NotWritten {
                bead,
                write,
                why: why.clone(),
            },
        });
        true
    }

    /// Forget the writes the read on screen has caught up with, which may
    /// have landed before bd's answer to one of them did. Reports whether
    /// there were any.
    fn caught_up(&mut self) -> bool {
        let read = self.forest.snapshot();
        self.unread.read(
            |bead| read.node(bead),
            |project| read.read_at.get(project).copied(),
        )
    }

    /// Go to a bead matching what has been typed into the prompt, counting
    /// from where the prompt went up, and have ready for the foot what the
    /// reader cannot see for themselves.
    ///
    /// Which is both halves now, on every landing. A search takes part of an
    /// id or part of a title, so the reader has typed a fragment rather than
    /// a name: the row they land on cannot tell them which bead it is,
    /// because the id it draws is the shortened one, and no row can tell them
    /// that eleven others matched.
    ///
    /// Under the exact match this widened, the row *was* the whole answer and
    /// the foot spoke up only when a second tracker held the same id. That is
    /// two facts a count says at once, so it says them and the special case
    /// goes.
    ///
    /// With nothing typed there is nothing to go to, and the forest goes back
    /// to where the prompt went up.
    fn seek(&mut self) -> bool {
        let Some(prompt) = &self.sought else {
            return false;
        };
        if prompt.query.typed().is_empty() {
            self.forest.restore(&prompt.origin);
            self.said = None;
        } else {
            self.said = Some(Said::from(
                self.forest.seek(prompt.query.typed(), &prompt.origin),
            ));
        }
        self.moved(true)
    }

    /// Step to the next bead matching what was last searched for, or to the
    /// one before it, reporting whether the screen has changed.
    ///
    /// A press before anything has been searched for has nothing to step
    /// through: nothing moves, nothing has gone wrong, and the foot has
    /// nothing to say about it.
    fn step_match(&mut self, forward: bool) -> bool {
        let Some(landed) = self.forest.next_match(forward) else {
            return false;
        };
        self.said = Some(Said::from(landed));
        self.moved(true);
        true
    }

    /// Take a snapshot just collected, reporting whether the screen has
    /// changed. One that found nothing moved changes only how long ago a
    /// project was read, and that only where a line on the screen says it.
    fn collected(&mut self, snapshot: Snapshot) -> bool {
        let dates_moved = self.dates_moved(&snapshot.read_at);
        // A refresh keeps the folds and the selection, so the cursor stays on
        // the bead the user put it on however the new snapshot has moved it.
        let work_moved = self.forest.refresh(snapshot);
        let caught_up = self.caught_up();
        let release_moved = self.settle_release();
        // The pane is on the band's own clock. What a collection can do to
        // the band is move the selection off the pane it is showing.
        self.follow();
        // And what it can do to the bead window is rewrite what the bead it
        // is on names, under a reader who is looking at one of them, or the
        // surface they are filling in.
        self.settle_ring();
        self.settle_surface();
        // Or move the bead's comments on.
        self.read_comments();
        work_moved || dates_moved || caught_up || release_moved
    }

    fn apply(&mut self, action: Action) -> bool {
        // Asking for the selected bead's pane to be brought to the front
        // changes nothing on this screen, and a row with no pane is a no-op:
        // there is nothing to focus and nothing has gone wrong. What the
        // provider makes of it arrives as an answer like a reading does.
        if action == Action::Focus {
            tail::focus(&self.forest, self.panes.as_ref());
            return false;
        }
        // Showing a bead changes the screen where there is one to show, and
        // starts from its top: the view a reader scrolled to the end of was
        // another bead's. A row with no bead behind it changes nothing.
        if action == Action::ShowBead {
            let opened = show::selected(&self.forest).is_some();
            if opened {
                self.show = Show::default();
                self.view_the_selected();
                self.settle_surface();
                // The way back out of a window is the forest it was opened
                // over, whatever the last one was opened over.
                self.trail.clear();
                self.read_comments();
            }
            return opened;
        }
        if action == Action::NextRelated {
            return self.step_related(Step::Forward);
        }
        if action == Action::PreviousRelated {
            return self.step_related(Step::Back);
        }
        if action == Action::ToggleTail {
            self.toggle_tail();
            return true;
        }
        if action == Action::CopyId {
            return self.copy_id();
        }
        if let Action::Write(write) = action {
            return self.begin(write);
        }
        if let Action::NextMatch | Action::PreviousMatch = action {
            return self.step_match(action == Action::NextMatch);
        }
        // The prompt goes up empty. What it holds is this side of the seam;
        // that it is up is the loop's, which is what makes a keystroke mean a
        // character of an id rather than the binding the same key carries.
        if action == Action::Search {
            self.sought = Some(Prompt {
                query: Query::default(),
                origin: self.forest.origin(),
            });
            return true;
        }

        let changed = self.forest.apply(action);
        self.moved(changed)
    }

    /// Move the bead view, leaving the selection under it where it is.
    fn scroll(&mut self, motion: Motion) -> bool {
        self.show.scroll(motion)
    }

    /// Move the forest's view, leaving the selection where the reader put it
    /// — off the screen where the notch has taken it there. The tail is not
    /// asked to follow, for the same reason: nothing has moved that the tail
    /// is an echo of.
    fn scrolled(&mut self, notch: Notch) -> bool {
        self.forest.scrolled(notch, self.drawing.notch)
    }

    /// And the bead view, by the same distance.
    fn scrolled_bead(&mut self, notch: Notch) -> bool {
        self.show.scrolled(notch, self.drawing.notch)
    }

    /// Whether the selection is still on the bead the view was opened on.
    fn bead_still_shown(&self) -> bool {
        let viewing = self.viewing.as_ref().map(|viewing| &viewing.bead);
        viewing.is_some() && viewing == self.selected_bead()
    }

    /// Put the selected bead's id on the terminal's clipboard and say so at
    /// the foot, where the selection is on a bead. Most rows are beads; on one
    /// that is not there is nothing to copy and nothing has gone wrong, as
    /// with `f`. A write the terminal would not take is not said either:
    /// the foot would be the one line on the screen that was untrue.
    fn copy_id(&mut self) -> bool {
        let Some(key) = self.selected_bead() else {
            return false;
        };
        let id = key.id.clone();
        if clipboard::copy(self.clipboard.as_mut(), &id).is_err() {
            return false;
        }
        self.said = Some(Said::Copied(id));
        true
    }

    /// Move the window on to the next Button of the bead's A2UI surface that
    /// a press reaches, or past the last of them to the next bead the shown
    /// bead names, or back the same way, as `step` says, reporting whether it
    /// moved. The Buttons come first because
    /// the description they are drawn in comes before every section naming a
    /// bead.
    ///
    /// Only beads the forest can take the reader to are stepped on to. A
    /// reference the forest draws nowhere is still on the page and still says
    /// so; putting the ring on it would offer a reader an Enter that does
    /// nothing.
    fn step_related(&mut self, step: Step) -> bool {
        if let Some(modal) = self.open_modal() {
            return self.step_inside(&modal, step);
        }
        let Some(node) = show::selected(&self.forest) else {
            return false;
        };
        let mentioned = show::mentioned(&self.forest, node);
        let related = show::related(node, &mentioned);
        let controls = self.show.controls().to_vec();
        let from = match self.show.on_control() {
            Some(on) => controls.iter().position(|control| control == on),
            None => self
                .show
                .on()
                .and_then(|id| show::at(node, &mentioned, id))
                .map(|at| controls.len() + at),
        };
        let to = show::stepped(from, controls.len() + related.len(), step, |at| {
            let Some(at) = at.checked_sub(controls.len()) else {
                return true;
            };
            show::first_naming(&related, at) && show::followable(&self.forest, related[at])
        });
        let Some(to) = to else {
            return false;
        };
        match to.checked_sub(controls.len()) {
            Some(at) => self.show.go_to(&related[at].id.clone()),
            None => self.show.stand_on(controls[to].clone()),
        }
        true
    }

    /// Move the window on to the next Button or input the content of the
    /// open Modal `modal` draws, or back to the one before, as `step` says,
    /// coming round past either end, reporting whether it moved. Nothing behind the Modal is reached, as
    /// the page keeps its focus inside an open one.
    fn step_inside(&mut self, modal: &Pressable, step: Step) -> bool {
        let inner: Vec<Pressable> = self
            .show
            .pressable()
            .filter(|pressable| inside(modal, MODAL_CONTENT, pressable))
            .cloned()
            .collect();
        let from = self
            .show
            .on_pressable()
            .and_then(|on| inner.iter().position(|pressable| pressable == on));
        let Some(to) = show::stepped(from, inner.len(), step, |_| true) else {
            return false;
        };
        self.show.press_on(inner[to].clone());
        true
    }

    /// The Modal the reader opened last on the bead's A2UI surface, where
    /// one is open.
    fn open_modal(&self) -> Option<Pressable> {
        let node = show::selected(&self.forest)?;
        let stored = show::surface_of(node, self.drawing.surface_key.as_deref())?;
        self.show.touched(node, stored)?.opened.last_open()
    }

    /// Whether a Modal is open on the bead's A2UI surface.
    fn holds_a_modal(&self) -> bool {
        self.open_modal().is_some()
    }

    /// What `Enter` does in the bead window, reporting whether it did
    /// anything: press the Button the ring is on, or follow the bead it is
    /// on. Where the reader has scrolled the ring out of view, `Enter` only
    /// brings it back, for the next `Enter` to act on.
    fn enter(&mut self) -> bool {
        self.show.bring_back_the_ring() || self.press() || self.follow_related()
    }

    /// Press the control the window's ring is on, reporting whether it is on
    /// one.
    ///
    /// The field for the reader's own words opens the entry for them, and the
    /// Send beside it responds with them.
    ///
    /// A press that answers the bead hands its write to the bead's tracker
    /// the way every write from the window goes, and one that opens a link
    /// hands it to the opener. A press on a CheckBox or on an option of a
    /// ChoicePicker changes the value the window keeps for it, and one on a
    /// TextField, a DateTimeInput or a Slider opens the entry for its value.
    /// A press on a tab's title shows its tab, and one on a Modal's trigger
    /// opens or closes it, on any bead. A press inside a Modal's trigger
    /// opens the Modal too. A Button or input is pressed as the frame drew
    /// it, over what the reader has done to the surface, so the bead is
    /// asked again whether it takes an answer, and the press works out its
    /// checks again, in case a collection has landed since.
    fn press(&mut self) -> bool {
        let Some(control) = self.show.on_control().cloned() else {
            return false;
        };
        let Some(node) = show::selected(&self.forest) else {
            return false;
        };
        let (bead, answerable) = (node.key(), self.unread.of(node).awaits_a_human(node));
        let pressed = match control {
            show::Control::Surface(pressed) => pressed,
            show::Control::Words if answerable && self.answers_for_itself(node) => {
                self.refuse_a_response(bead);
                return true;
            }
            show::Control::Words if answerable => {
                self.entry = Some(Entry {
                    takes: Takes::WordsToKeep,
                    query: Query::holding(self.show.words(&bead)),
                    bead,
                });
                return true;
            }
            show::Control::Send if answerable => {
                self.send(bead);
                return true;
            }
            show::Control::Words | show::Control::Send => return true,
        };
        let Some(stored) = show::surface_of(node, self.drawing.surface_key.as_deref()) else {
            return false;
        };
        let Ok(surface) = show::surface(stored, &node.id, self.show.touched(node, stored)) else {
            return false;
        };
        let at = clock::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let operated = surface.operated(&pressed, &at, self.show.words(&bead));
        if operated == Operated::Nothing {
            return true;
        }
        let opened = match &operated {
            Operated::Opened(opened) => opened.clone(),
            _ => surface.opened().clone(),
        };
        let opened = surface.opened_by(&pressed, opened);
        if opened != *surface.opened() {
            self.show.open(node, stored, opened);
        }
        let pressed_a_button = match operated {
            Operated::Pressed(pressed_a_button) => pressed_a_button,
            Operated::Changed(model) if answerable => {
                if let Some(at) = surface.writes_at(&pressed) {
                    self.show.enter(node, stored, model, at);
                }
                return true;
            }
            Operated::Asks {
                asks,
                holding,
                obscured,
            } if answerable => {
                self.entry = Some(Entry {
                    takes: Takes::Value {
                        stored: stored.to_string(),
                        input: pressed,
                        asks,
                        obscured,
                    },
                    bead,
                    query: Query::holding(&holding),
                });
                return true;
            }
            Operated::Unchanged(why) => {
                self.said = Some(Said::NotEntered(phrase::not_entered(&why)));
                return true;
            }
            Operated::Opened(_)
            | Operated::Changed(_)
            | Operated::Asks { .. }
            | Operated::Nothing => return true,
        };
        match pressed_a_button {
            Pressed::Answers(a2ui::Answer { write, given }) if answerable => {
                self.make(bead, write, given);
            }
            Pressed::Opens(url) => {
                self.said = Some(match a2ui::web_address(&url) {
                    Some(url) => match self.opener.open(url) {
                        Ok(()) => Said::Opening(url.to_string()),
                        Err(why) => Said::NotOpened {
                            url: url.to_string(),
                            why: why.to_string(),
                        },
                    },
                    None => Said::NotOpened {
                        url,
                        why: phrase::NOT_A_WEB_ADDRESS.to_string(),
                    },
                });
            }
            Pressed::Answers(_) | Pressed::Disabled(_) | Pressed::Nothing => {}
        }
        true
    }

    /// Enter `typed`, which the reader typed into the entry for the input
    /// `input` of `bead`'s A2UI surface, into the value the window keeps for
    /// it, or say why it was not. Nothing where the window has moved off the
    /// bead, the bead takes no answer any more, or the surface no longer
    /// draws the input.
    fn enter_value(&mut self, bead: &BeadKey, opened_on: &str, input: &Pressable, typed: &str) {
        let Some(node) = show::selected(&self.forest)
            .filter(|node| node.key() == *bead && self.unread.of(node).awaits_a_human(node))
        else {
            return;
        };
        let stored = show::surface_of(node, self.drawing.surface_key.as_deref());
        let Some(stored) = stored.filter(|stored| *stored == opened_on) else {
            self.said = Some(Said::NotEntered(phrase::surface_changed().to_string()));
            return;
        };
        let Ok(surface) = show::surface(stored, &node.id, self.show.touched(node, stored)) else {
            return;
        };
        match surface.entered(input, typed).zip(surface.writes_at(input)) {
            Some((Ok(model), at)) => self.show.enter(node, stored, model, at),
            Some((Err(why), _)) => self.said = Some(Said::NotEntered(phrase::not_entered(&why))),
            None => {}
        }
    }

    /// Carry what the reader has done to the window's bead's A2UI surface
    /// into the surface its key holds now, where a collection has changed
    /// it, and start keeping for the bead where the window was keeping for
    /// another.
    ///
    /// An entry open on the surface that changed carries too, as the words
    /// being typed into a field on the page do. It stays open with its words
    /// on the input that writes the same place in the new surface, asking
    /// as that input asks, and the ring goes to that input. Where no input
    /// writes there, the entry goes, the foot says why and the window says
    /// it dropped something.
    fn settle_surface(&mut self) {
        let Some(node) = show::selected(&self.forest) else {
            return;
        };
        let stored = show::surface_of(node, self.drawing.surface_key.as_deref());
        let typing_at = match self.entry.as_ref().map(|entry| (&entry.takes, &entry.bead)) {
            Some((
                Takes::Value {
                    stored: on, input, ..
                },
                bead,
            )) if *bead == node.key() && stored != Some(on.as_str()) => Some(
                show::surface(on, &node.id, self.show.touched(node, on))
                    .ok()
                    .and_then(|was| was.writes_at(input)),
            ),
            _ => None,
        };
        let unread = self.unread.of(node);
        self.show.carry(node, stored, show::answering(unread, node));
        let Some(typing_at) = typing_at else {
            return;
        };
        let now = clock::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let moved = stored.zip(typing_at).and_then(|(stored, at)| {
            let surface = show::surface(stored, &node.id, self.show.touched(node, stored)).ok()?;
            surface
                .inputs_writing(&at, unread.awaits_a_human(node))
                .into_iter()
                .find_map(|input| match surface.operated(&input, &now, "") {
                    Operated::Asks { asks, obscured, .. } => Some((stored, input, asks, obscured)),
                    _ => None,
                })
        });
        match (moved, self.entry.as_mut()) {
            (Some((stored, input, asks, obscured)), Some(entry)) => {
                entry.takes = Takes::Value {
                    stored: stored.to_string(),
                    input: input.clone(),
                    asks,
                    obscured,
                };
                self.show.press_on(input);
            }
            _ => {
                self.entry = None;
                self.said = Some(Said::NotEntered(phrase::surface_changed().to_string()));
                if let Some(stored) = stored {
                    self.show.dropped_an_entry(node, stored);
                }
            }
        }
    }

    /// The bead the window's ring is on, where it is on one the forest draws.
    fn related_key(&self) -> Option<BeadKey> {
        let node = show::selected(&self.forest)?;
        let mentioned = show::mentioned(&self.forest, node);
        let on = show::related(node, &mentioned)
            .into_iter()
            .find(|named| Some(named.id.as_str()) == self.show.on())?;
        show::key_of(&self.forest, on)
    }

    /// Take the ring off a bead a collection has taken away: one this bead no
    /// longer names, or one no tree draws any more.
    ///
    /// A ring is an offer to press `Enter`, and the offer has to go when what
    /// it points at does. Left standing it is drawn on whichever bead has
    /// taken that row, so the reader sees a ring that has not moved and a key
    /// that goes somewhere they never pointed at.
    fn settle_ring(&mut self) {
        if self.show.on().is_none() {
            return;
        }
        let still_there = show::selected(&self.forest).is_some_and(|node| {
            let mentioned = show::mentioned(&self.forest, node);
            show::related(node, &mentioned)
                .into_iter()
                .find(|named| Some(named.id.as_str()) == self.show.on())
                .is_some_and(|named| show::followable(&self.forest, named))
        });
        if !still_there {
            self.show.go_nowhere();
        }
    }

    /// Follow the reference the ring is on, reporting whether the window
    /// moved.
    ///
    /// The selection moves to the bead, and the window follows it there
    /// because the window is drawn from the selection. What is kept to come
    /// back to is where the reader was — the copy of the bead they were
    /// reading, and the row of it they pressed on.
    fn follow_related(&mut self) -> bool {
        let Some(key) = self.related_key() else {
            return false;
        };
        let Some(came_from) = self.forest.place().cloned() else {
            return false;
        };
        if !self.forest.go_to(&key) {
            return false;
        }
        self.trail.push((came_from, self.show.clone()));
        self.show = Show::default();
        self.view_the_selected();
        self.settle_surface();
        self.read_comments();
        self.moved(true);
        true
    }

    /// Go back to the bead the reader followed a reference from, reporting
    /// whether there was one to go back to.
    ///
    /// A bead the forest has stopped drawing since is passed over rather than
    /// landed on, so a collection that takes a step of the way back out of
    /// the tree leaves the reader further back rather than nowhere.
    ///
    /// The ring that comes back with it is settled here as well, because a
    /// collection settles the window the reader is looking at and reaches
    /// none of the ones parked behind it. The way back is where a stale one
    /// arrives.
    /// Close the Modal the reader opened last on the bead's A2UI surface,
    /// reporting whether one was open. A ring inside it goes back to what
    /// opened it, as the page's focus does.
    fn close_a_modal(&mut self) -> bool {
        let Some(node) = show::selected(&self.forest) else {
            return false;
        };
        let Some(stored) = show::surface_of(node, self.drawing.surface_key.as_deref()) else {
            return false;
        };
        let Some(opened) = self
            .show
            .touched(node, stored)
            .map(|touched| &touched.opened)
        else {
            return false;
        };
        let (Some(modal), Some(closed)) = (opened.last_open(), opened.closing_the_last()) else {
            return false;
        };
        self.show.open(node, stored, closed);
        if self
            .show
            .on_pressable()
            .is_some_and(|ring| inside(&modal, MODAL_CONTENT, ring))
        {
            let opener = self
                .show
                .pressable()
                .find(|pressable| **pressable == modal || inside(&modal, MODAL_TRIGGER, pressable))
                .cloned();
            match opener {
                Some(opener) => self.show.press_on(opener),
                None => self.show.go_nowhere(),
            }
        }
        true
    }

    fn retrace(&mut self) -> bool {
        while let Some((place, show)) = self.trail.pop() {
            if self.forest.go_to_place(&place) {
                self.show = show;
                self.view_the_selected();
                self.settle_ring();
                self.settle_surface();
                self.read_comments();
                self.moved(true);
                return true;
            }
        }
        false
    }

    /// Take the bead the selection is on for the one the window is on from
    /// now.
    fn view_the_selected(&mut self) {
        self.viewing = self.selected_bead().cloned().map(|bead| Viewing {
            bead,
            since: clock::now(),
            listed_before: self.forest.snapshot().agents_listed_at,
        });
        self.settle_release();
    }

    /// Hold a release back until the agents have been listed since the window
    /// came to its bead, reporting whether that changes what the bead offers.
    fn settle_release(&mut self) -> bool {
        let offered = self.offers_a_release();
        let Some(viewing) = &mut self.viewing else {
            return false;
        };
        let listed_at = self.forest.snapshot().agents_listed_at;
        let listed = viewing.has_agents_listed(listed_at, clock::now());
        self.unread.agents_listed(listed);
        offered != self.offers_a_release()
    }

    fn offers_a_release(&self) -> bool {
        show::selected(&self.forest)
            .is_some_and(|node| self.unread.of(node).takes(Write::Release, node))
    }

    /// What the collector is told the view is on.
    fn focused_on(&self) -> Focused {
        let claim_with_no_agent =
            show::selected(&self.forest).is_some_and(|node| offered::released_from(node).is_some());
        Focused {
            on: self.forest.focused_on(),
            on_a_release_since: self
                .viewing
                .as_ref()
                .filter(|_| claim_with_no_agent)
                .map(|viewing| viewing.since),
        }
    }

    /// The bead the selection is on: a bead's own row, or a tree's header,
    /// which carries its root.
    fn selected_bead(&self) -> Option<&BeadKey> {
        self.forest.lines().get(self.forest.selected_line())?.bead()
    }
}

/// The alternate screen, and what is drawn on it.
///
/// The terminal is on the alternate screen, in raw mode and reporting the
/// mouse for as long as this lives, so dropping it puts the terminal back
/// however the loop ended. A panic hook puts it back as well, and `Drop`
/// runs as the panic unwinds, so a crash does not leave a wedged tty behind
/// either. A signal arrives as an event the loop returns on, so it is the
/// same drop again rather than a second way of restoring anything.
///
/// Generic over the backend so that a test can run the loop over the real
/// screen on a buffer: `showing` is the one way to a screen on the reader's
/// terminal.
pub(super) struct Screen<B: PutBack = CrosstermBackend<Stdout>> {
    terminal: ManuallyDrop<Terminal<B>>,
    shown: Shown,
}

/// A backend `Screen` hands back as it found it when it is dropped, and
/// sends what goes to the terminal outside a frame.
pub(super) trait PutBack: Backend<Error: Send + Sync + 'static> {
    fn put_back(&mut self);

    /// Send the terminal `said` before the next frame, as a picture is.
    fn send(&mut self, said: &str) -> io::Result<()>;
}

impl Screen {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn showing(
        snapshot: Snapshot,
        panes: Box<dyn Panes>,
        writes: Box<dyn Writes>,
        comments: Box<dyn Comments>,
        fetches: Box<dyn Fetches>,
        projects: Vec<Project>,
        at_startup: Vec<Notice>,
        drawing: Drawing,
        started: DateTime<Utc>,
    ) -> anyhow::Result<Self> {
        put_the_terminal_back_on_a_panic();
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen)?;
        let terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
        // Built before the mouse is asked for, so that a terminal which
        // refuses is still put back by the `Drop` this now has.
        let screen = Self {
            terminal: ManuallyDrop::new(terminal),
            shown: Shown::of(
                snapshot,
                panes,
                Box::new(io::stdout()),
                writes,
                Box::new(SystemOpener),
                comments,
                projects,
                drawing,
                at_startup,
                started,
                fetches,
            ),
        };

        // Capture costs the reader the terminal's own mouse: while `bdi` is
        // up, dragging over the window no longer selects text in it. It is
        // taken anyway and unconditionally, because in the terminal this is
        // read in it costs less than it looks. herdr owns the mouse above
        // the pane and keeps its copy mode, which selects by keyboard; kitty
        // keeps its shift-drag, which bypasses whatever the application
        // grabbed. So what is given up is drag-selection inside one pane,
        // and what is bought is the pointer working at all.
        execute!(io::stdout(), EnableMouseCapture)?;
        execute!(io::stdout(), EnableBracketedPaste)?;

        // Nothing above has erased anything: entering the alternate screen is
        // the terminal's business, and the first frame writes only the cells
        // it has ink for, so every cell it leaves blank keeps whatever the
        // terminal was showing there. Erasing here is what makes the screen
        // `bdi`'s.
        //
        // Not `terminal.clear()`, which opens by asking the terminal where
        // the cursor is and waiting for the reply.
        execute!(io::stdout(), Clear(ClearType::All))?;

        // Asked and not waited for: the keys thread hears the answer, if
        // one comes, among the reader's keys.
        io::Write::write_all(&mut io::stdout(), graphics::QUERY.as_bytes())?;
        io::Write::flush(&mut io::stdout())?;

        Ok(screen)
    }

    /// Start focused on the beads the command line named, each once a
    /// collection draws it.
    pub(super) fn focus_when_drawn(&mut self, beads: Vec<BeadKey>) {
        self.shown.forest.focus_when_drawn(beads);
    }

    /// Start in the ready list, as `r` would put it there.
    pub(super) fn list_ready(&mut self) {
        self.shown.apply(Action::ToggleReadyList);
    }
}

/// Put the terminal back before a panic is reported, so the report lands on
/// the reader's screen rather than on the alternate one.
///
/// This replaces the hook `ratatui::init` installs. That hook's `restore`
/// reports a failure on stderr and panics when the report fails too, which
/// it does once the terminal has gone, and a panic inside a panic hook
/// aborts.
fn put_the_terminal_back_on_a_panic() {
    let reports_a_panic = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = ratatui::try_restore();
        reports_a_panic(info);
    }));
}

/// The search prompt: what has been typed into it, and where the search
/// began.
struct Prompt {
    query: Query,
    origin: forest::Origin,
}

/// The comments last read for a bead, and the bead's comment count and last
/// update when they were asked for, which a collection that moves either
/// asks for them again. None where the last read failed, which the next
/// collection or look at the agents asks for again whatever it moved.
struct CommentsRead {
    bead: BeadKey,
    at: Option<(u64, Option<DateTime<Utc>>)>,
    comments: Vec<Comment>,
}

/// The comments `read` holds for `node`, which are none where they were read
/// for another bead.
fn comments_on<'a>(read: Option<&'a CommentsRead>, node: &Node) -> &'a [Comment] {
    read.filter(|read| read.bead.project == node.project && read.bead.id == node.id)
        .map_or(&[], |read| read.comments.as_slice())
}

/// The entry: what it takes, the bead that goes to, and what has been
/// typed.
///
/// The bead is kept rather than read off the window when Enter is pressed,
/// so what was typed goes to the bead the entry was opened on.
struct Entry {
    takes: Takes,
    bead: BeadKey,
    query: Query,
}

/// What the entry takes.
enum Takes {
    /// The words of a write.
    Words(Write),
    /// The reader's own words, kept for the press that answers the bead.
    WordsToKeep,
    /// The value of an input of the bead's A2UI surface: the surface as
    /// stored when the entry opened, the input, what the entry asks for it,
    /// and whether what is typed is drawn as dots.
    Value {
        stored: String,
        input: Pressable,
        asks: String,
        obscured: bool,
    },
}

impl Entry {
    /// What the entry asks.
    fn asks(&self) -> &str {
        match &self.takes {
            Takes::Words(write) => phrase::asks(*write),
            Takes::WordsToKeep => phrase::RESPONSE_TO_KEEP,
            Takes::Value { asks, .. } => asks,
        }
    }

    /// Whether what is typed is drawn as dots.
    fn obscured(&self) -> bool {
        matches!(self.takes, Takes::Value { obscured: true, .. })
    }
}

/// Put a paste into a prompt at its cursor, reporting whether what it holds
/// changed. A prompt is one line, so the line break a copied line usually
/// ends in is left out.
fn typed_in(query: &mut Query, text: &str) -> bool {
    let mut changed = false;
    for glyph in text.chars().filter(|glyph| !glyph.is_control()) {
        changed |= query.edit(Edit::Character(glyph)) == Edited::Changed;
    }
    changed
}

/// Which part of a Modal a press reaches inside it, as `Pressable::at`
/// counts them: its trigger, and its content.
const MODAL_TRIGGER: usize = 0;
const MODAL_CONTENT: usize = 1;

/// Whether `pressable` is drawn inside the `part` of the Modal `modal`.
fn inside(modal: &Pressable, part: usize, pressable: &Pressable) -> bool {
    pressable.at.len() > modal.at.len()
        && pressable.at.starts_with(&modal.at)
        && pressable.at[modal.at.len()] == part
}

/// Words pasted into the entry as one line: each line break or tab between
/// words becomes a space, and the line break a copied line ends in is left
/// out.
fn one_line(text: &str) -> String {
    text.trim_end_matches(['\r', '\n'])
        .split(['\r', '\n', '\t'])
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// One frame: the forest, the tail beneath it, the height the forest is told
/// it has, and the window over it when one is up — the bindings, or a bead.
///
/// Outside the `terminal.draw` closure so a test backend can drive the whole
/// frame. This is the only place the three bands are agreed on, and `^D` and
/// `^U` are the part of that agreement nothing on screen would show was
/// broken. A window goes on last because it sits over the forest rather
/// than in place of it.
///
/// Answers what the frame settles for whoever draws the next one.
#[allow(clippy::too_many_arguments)]
fn paint(
    frame: &mut Frame,
    forest: &mut Forest,
    layout: &Layout,
    tail: draw::Band<'_>,
    tail_band: TailBand,
    over: Over<'_>,
    foot: draw::Foot,
    collecting: &[Awaited],
    lapsed: &[String],
    now: DateTime<Utc>,
) -> Settled {
    let bands = draw::regions(frame.area(), forest.lines().len(), tail_band);
    forest.fit(bands.forest.height as usize);
    let dated = draw::draw(frame, bands, forest, layout, collecting, lapsed, now, foot);
    draw::draw_tail(frame, bands.tail, tail);
    match over {
        Over::Nothing => {}
        Over::Bindings => key_bindings(frame, frame.area(), &bindings()),
        Over::Bead(show, surface_key, read, pictures, unread) => {
            if let Some(node) = show::selected(forest) {
                let mentioned = show::mentioned(forest, node);
                // The window's view keeps what the reader did to the
                // surface, and is the window's to move as it draws.
                let touched = show.touched_into(node, surface_key).cloned();
                let words = show.words(&node.key()).to_string();
                let describing =
                    Describing::of(node, surface_key, pictures, touched.as_ref(), &words);
                // Whether a bead this one names can be gone to is the
                // forest's to answer, and the window asks it of each of them:
                // the ids it answers for are drawn in blue, and the title
                // says which keys are worth pressing on the strength of it.
                show::show(
                    frame,
                    frame.area(),
                    node,
                    describing,
                    unread.of(node),
                    &mentioned,
                    comments_on(read, node),
                    show::fraction(forest),
                    show,
                    &|related| show::followable(forest, related),
                );
            }
        }
    }
    Settled {
        room: draw::regions(frame.area(), forest.lines().len(), TailBand::Shown)
            .tail
            .height
            .saturating_sub(1),
        dated: Dated::on(dated, frame.buffer_mut()),
    }
}

/// What only a finished frame can say.
struct Settled {
    /// How many of the pane's lines the band has room for under its rule,
    /// hidden or not, so a band brought back asks for a band's worth.
    room: u16,
    /// The projects whose freshness is on the frame.
    dated: Dated,
}

/// The window over the forest, where one is up, with what drawing it needs:
/// the loop's `Showing`, met by the view the screen holds for it.
enum Over<'a> {
    Nothing,
    Bindings,
    /// The bead window, the metadata key holding a bead's A2UI surface
    /// where the config names one, the comments last read for the bead the
    /// window is on, the pictures the terminal holds for its Images, and the
    /// writes made from the window that no read has caught up with.
    Bead(
        &'a mut Show,
        Option<&'a str>,
        Option<&'a CommentsRead>,
        &'a Pictures,
        &'a UnreadWrites,
    ),
}

/// The row under the tail for whatever is up over the forest.
///
/// The bindings go up over the forest rather than over a bead, and the prompt
/// is drawn over the keys rather than beside them, so both leave the forest's
/// row where it was.
fn keys_under(over: &Over<'_>, forest: &Forest) -> Vec<String> {
    match over {
        Over::Bead(.., unread) => {
            let taken: Vec<Write> = show::selected(forest)
                .map(|node| unread.of(node).taken(node))
                .unwrap_or_default();
            bead_key_rows(&taken)
        }
        Over::Nothing | Over::Bindings => forest_key_rows(forest.is_focused()),
    }
}

#[cfg(panic = "abort")]
compile_error!(
    "putting the terminal back is `Screen`'s `Drop`, and a build with \
     `panic = \"abort\"` runs no `Drop`: a panic under it leaves the alternate \
     screen up, the terminal in raw mode, and the mouse reporting every move"
);

impl<B: PutBack> Drop for Screen<B> {
    fn drop(&mut self) {
        self.terminal.backend_mut().put_back();
        // `Terminal`'s own drop shows a cursor it hid, and panics reporting a
        // failure on a terminal that has gone. So the cursor is shown here,
        // and a terminal that would not show it is left undropped.
        if self.terminal.show_cursor().is_ok() {
            // SAFETY: this is `Screen`'s drop, so nothing uses the terminal
            // after it.
            unsafe { ManuallyDrop::drop(&mut self.terminal) };
        }
    }
}

impl PutBack for CrosstermBackend<Stdout> {
    fn send(&mut self, said: &str) -> io::Result<()> {
        io::Write::write_all(self, said.as_bytes())?;
        io::Write::flush(self)
    }

    fn put_back(&mut self) {
        // Ahead of the restore, mirroring the order they were turned on in.
        // A terminal left reporting the mouse writes an escape sequence into
        // whatever runs next for every cell the pointer crosses, and there
        // is nothing left running to ask it to stop.
        //
        // Every way the run can end comes through here — the loop returning
        // on 'q', a panic unwinding, and a signal, which the loop answers by
        // returning.
        leaving::leave_by_the_deadline();
        let _ = execute!(io::stdout(), DisableBracketedPaste, DisableMouseCapture);
        // Not `restore`, which panics reporting a failure on a terminal that
        // has gone.
        let _ = ratatui::try_restore();
        leaving::hand_over_what_was_written();
    }
}

impl<B: PutBack> View for Screen<B> {
    fn collected(&mut self, snapshot: Snapshot) -> bool {
        self.shown.collected(snapshot)
    }

    fn vouched(&mut self, project: &str, as_of: DateTime<Utc>) -> bool {
        self.shown.vouched(project, as_of)
    }

    fn looked(&mut self, looked: Looked) -> bool {
        self.shown.looked(looked)
    }

    fn collecting(&mut self, awaited: &[Awaited]) -> bool {
        self.shown.collecting(awaited)
    }

    fn lapsed(&mut self, projects: &[String]) -> bool {
        self.shown.lapsed(projects)
    }

    fn holds_for(&self, drawn_at: DateTime<Utc>) -> Option<Duration> {
        self.shown.holds_for(drawn_at)
    }

    fn tailed(&mut self, answer: Answer, now: DateTime<Utc>) -> bool {
        self.shown.tailed(answer, now)
    }

    fn draws_pictures(&mut self, draws: bool) -> bool {
        self.shown.draws_pictures(draws)
    }

    fn fetched(&mut self, fetched: Fetched) -> bool {
        self.shown.fetched(fetched)
    }

    fn holds_picture(&mut self, id: u32, holds: bool) -> bool {
        self.shown.holds_picture(id, holds)
    }

    fn reread(&mut self, now: DateTime<Utc>) {
        self.shown.reread(now);
    }

    fn reloaded(&mut self, reloaded: Reloaded<'_>, now: DateTime<Utc>) -> bool {
        self.shown.reloaded(reloaded, now)
    }

    fn taking(&mut self, stopped: Option<String>) -> bool {
        self.shown.taking(stopped)
    }

    fn rereads_in(&self, now: DateTime<Utc>) -> Option<Duration> {
        self.shown.rereads_in(now)
    }

    fn pressed(&mut self) -> bool {
        self.shown.pressed()
    }

    fn keep_what_is_open(&mut self) {
        self.shown.forest.keep_what_is_open();
    }

    fn apply(&mut self, action: Action) -> bool {
        self.shown.apply(action)
    }

    fn typing(&mut self, typing: Typing) -> bool {
        self.shown.typing(typing)
    }

    fn pasted(&mut self, text: &str) -> bool {
        self.shown.pasted(text)
    }

    fn wrote(&mut self, wrote: &Wrote) -> bool {
        self.shown.wrote(wrote)
    }

    fn scroll(&mut self, motion: Motion) -> bool {
        self.shown.scroll(motion)
    }

    fn scrolled(&mut self, notch: Notch) -> bool {
        self.shown.scrolled(notch)
    }

    fn scrolled_bead(&mut self, notch: Notch) -> bool {
        self.shown.scrolled_bead(notch)
    }

    fn bead_still_shown(&self) -> bool {
        self.shown.bead_still_shown()
    }

    fn commented(&mut self, commented: Commented) -> bool {
        self.shown.commented(commented)
    }

    fn closed_bead(&mut self) {
        self.shown.viewing = None;
        self.shown.read = None;
        if matches!(self.shown.said, Some(Said::CommentsNotRead(_))) {
            self.shown.said = None;
        }
    }

    fn focused_on(&self) -> Focused {
        self.shown.focused_on()
    }

    fn follow(&mut self) -> bool {
        self.shown.enter()
    }

    fn entering(&self) -> bool {
        self.shown.entry.is_some()
    }

    fn holds_a_modal(&self) -> bool {
        self.shown.holds_a_modal()
    }

    fn close_a_modal(&mut self) -> bool {
        self.shown.close_a_modal()
    }

    fn retrace(&mut self) -> bool {
        self.shown.retrace()
    }

    fn clicked(&mut self, row: u16) -> bool {
        let screen = self.terminal.get_frame().area();
        self.shown.clicked(screen, row)
    }

    fn clicked_bead(&mut self, column: u16, row: u16) -> Landed {
        let screen = self.terminal.get_frame().area();
        self.shown.clicked_bead(screen, column, row)
    }

    fn draw(&mut self, showing: Showing, now: DateTime<Utc>) -> anyhow::Result<()> {
        self.shown.want_pictures(showing);
        self.shown.pictured.measured(cell());
        let sending = self.shown.pictured.sending();
        if !sending.is_empty() {
            self.terminal.backend_mut().send(&sending)?;
        }
        let says = self.shown.says(now);
        let Shown {
            forest,
            tail,
            tail_band,
            show,
            collecting,
            lapsed,
            said,
            sought,
            entry,
            drawing,
            room,
            pictured,
            read,
            unread,
            dated,
            ..
        } = &mut self.shown;
        let over = match showing {
            Showing::Forest | Showing::Searching => Over::Nothing,
            Showing::Bindings => Over::Bindings,
            Showing::Bead | Showing::Writing => Over::Bead(
                show,
                drawing.surface_key.as_deref(),
                read.as_ref(),
                pictured.held(),
                unread,
            ),
        };
        let keys = keys_under(&over, forest);
        let prompt = match (sought.as_ref(), entry.as_ref()) {
            (_, Some(entry)) => Some(draw::Prompt {
                asks: entry.asks(),
                query: &entry.query,
                obscured: entry.obscured(),
            }),
            (Some(prompt), None) => Some(draw::Prompt {
                asks: phrase::SEEKING,
                query: &prompt.query,
                obscured: false,
            }),
            (None, None) => None,
        };
        let foot = draw::Foot {
            standing: &says,
            said: said.as_ref(),
            prompt,
            keys: &keys,
        };
        let band = draw::Band {
            tail,
            background: drawing.background,
        };
        self.terminal.draw(|frame| {
            let settled = paint(
                frame,
                forest,
                &drawing.layout,
                band,
                *tail_band,
                over,
                foot,
                collecting,
                lapsed,
                now,
            );
            *room = settled.room;
            *dated = Some(settled.dated);
        })?;
        Ok(())
    }
}

/// The size in pixels of one of the terminal's cells, where it says.
fn cell() -> Option<Cell> {
    let size = window_size().ok()?;
    let width = u32::from(size.width) / u32::from(size.columns).max(1);
    let height = u32::from(size.height) / u32::from(size.rows).max(1);
    (width > 0 && height > 0).then_some(Cell { width, height })
}

#[cfg(test)]
mod tests {
    mod driven;
    mod fold_keys;
    mod sessions;
    mod still;

    use super::*;
    use crate::app::Wanted;
    use crate::collect::bd::NEEDS_A_HUMAN;
    use crate::collect::picture::testing::png_of;
    use crate::collect::picture::Png;
    use crate::collect::run::{FailureKind, RunFailure};
    use crate::config::Scope;
    use crate::model::edges::Related;
    use crate::model::join::{AgentRef, BeadKey, JoinSource};
    use crate::model::snapshot::{
        a_provider, Counts, Filter, Node, ProviderState, TrackerState, Tree,
    };
    use crate::model::tree::Link;
    use crate::model::types::testing::key as pane_key;
    use crate::model::types::Printed;
    use crate::model::types::{Edge, PaneStatus, Status};
    use crate::tui::fixtures::{a_snapshot, arkham, ferry, reading, PATIENCE};
    use crate::tui::keys::tests::key;
    use crate::tui::keys::{action, key_row, AT_THE_PROMPT, BINDINGS};
    use crate::tui::pictured::testing::{Asked as AskedForPictures, Unfetched};
    use crate::view::a2ui::fixtures::{
        fixture, fixtures, modal_holding_a_button, modal_triggered_beside_a_button, Fixture,
    };
    use crate::view::a2ui::{read as read_surface, Pressable};
    use crate::view::bindings::{bindings_block, bindings_window};
    use crate::view::forest::Spine;
    use crate::view::lines::{Content, GroupKind};
    use crate::view::painted::{sent_by, Painted, Run};
    use crate::view::palette;
    use crate::view::row::Cell;
    use crate::view::walk::{self, Rows};
    use crate::view::Motion;
    use base64::prelude::{Engine as _, BASE64_STANDARD};
    use chrono::Utc;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyCode;
    use ratatui::layout::Rect;
    use ratatui::style::{Modifier, Style};
    use std::collections::BTreeMap;
    use std::collections::BTreeSet;
    use std::os::fd::AsRawFd;
    use std::process::Command;
    use std::sync::{Arc, Mutex};

    /// Where a test's writes are handed: each one as the screen made it, with
    /// the name of the project it found for the bead.
    #[derive(Clone, Default)]
    pub(super) struct Writing(Arc<Mutex<Vec<Made>>>);

    /// One write as a test sees it made: the project's name, the bead, the
    /// write and the words given with it.
    pub(super) type Made = (String, BeadKey, Write, String);

    impl Writing {
        pub(super) fn made(&self) -> Vec<Made> {
            self.0.lock().expect("the writes").clone()
        }
    }

    /// Where a test's links are handed to be opened: each one, in the order
    /// the screen opened them.
    #[derive(Clone, Default)]
    pub(super) struct Opening(Arc<Mutex<Vec<String>>>);

    impl Opening {
        fn opened(&self) -> Vec<String> {
            self.0.lock().expect("the links").clone()
        }
    }

    impl Opens for Opening {
        fn open(&self, url: &str) -> io::Result<()> {
            self.0.lock().expect("the links").push(url.to_string());
            Ok(())
        }
    }

    impl Writes for Writing {
        fn write(&self, project: &Project, bead: BeadKey, write: Write, given: String) {
            self.0
                .lock()
                .expect("the writes")
                .push((project.name.clone(), bead, write, given));
        }
    }

    /// Where a test's reads of a bead's comments are asked for: each bead,
    /// with the name of the project the screen found for it.
    #[derive(Clone, Default)]
    pub(super) struct Asked(Arc<Mutex<Vec<(String, BeadKey)>>>);

    impl Asked {
        pub(super) fn for_comments(&self) -> Vec<(String, BeadKey)> {
            self.0.lock().expect("the reads").clone()
        }
    }

    impl Comments for Asked {
        fn read(&self, project: &Project, bead: BeadKey) {
            self.0
                .lock()
                .expect("the reads")
                .push((project.name.clone(), bead));
        }
    }

    /// What the bindings window has inside its border, one string per row,
    /// with the forest it sits over left out. Trailing blanks are trimmed, so
    /// anything the window failed to clear survives into the assertion.
    fn window_inner(width: u16, height: u16) -> Vec<String> {
        let mut forest = forest::flatten(a_grove(30));
        let screen = screen_of(
            &mut forest,
            &Tail::Silent("nothing to tail"),
            width,
            height,
            Over::Bindings,
        )
        .rows();
        let inner =
            bindings_block().inner(bindings_window(Rect::new(0, 0, width, height), &bindings()));

        (inner.y..inner.y + inner.height)
            .map(|y| {
                screen[y as usize]
                    .chars()
                    .skip(inner.x as usize)
                    .take(inner.width as usize)
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    /// The instant a test frame is drawn at. Nothing in these fixtures has
    /// been read, so no line quotes it; it is here because a frame is always
    /// drawn at some instant and a test must not pick a moving one.
    fn an_instant() -> DateTime<Utc> {
        use chrono::TimeZone;
        Utc.with_ymd_and_hms(2026, 8, 30, 10, 22, 14).unwrap()
    }

    /// A run that found everything it looked for at startup, so the foot
    /// begins with nothing on it but the keys.
    fn nothing_said() -> Vec<Notice> {
        Vec::new()
    }

    /// The bead this view exists for: a binding added to the table and left
    /// out of the view is the failure being guarded against, so the view is
    /// asserted against the table rather than against a list beside it.
    #[test]
    fn the_key_bindings_view_names_every_binding_the_mapping_holds() {
        let tables = BINDINGS
            .iter()
            .map(|binding| (binding.keys, binding.does))
            .chain(AT_THE_PROMPT.iter().map(|row| (row.keys, row.does)))
            .collect::<Vec<_>>();
        let drawn = window_inner(100, tables.len() as u16 + 2);

        for (keys, does) in tables {
            let named = keys
                .iter()
                .map(|bound| bound.named)
                .collect::<Vec<_>>()
                .join(", ");
            assert!(
                drawn
                    .iter()
                    .any(|row| row.contains(&named) && row.contains(does)),
                "{named} ({does}) has no line in {drawn:#?}",
            );
        }
    }

    /// The bead: a reader opens `?` to look up the key for the row they are
    /// on, so that row has to still be on the screen. The full-screen view
    /// this replaced took the whole forest away.
    ///
    /// Asserted a row taller than the table, which is where the property is
    /// the window's rather than the table's. The table wants a row per
    /// binding plus its two borders, and it has outgrown a twenty-four-row
    /// screen — so on the terminal size everything else here is measured at,
    /// the forest survives in the columns beside the window and in no row
    /// above or below it. That is the clamp doing what it does on every
    /// screen too short for the table.
    ///
    /// The width is the half that binds now. A `does:` line long enough to
    /// take the window to the full eighty columns takes the forest away in
    /// the other direction, which is the same defect the height clamp exists
    /// to avoid — so this is what a binding's wording is measured against.
    ///
    /// Nothing here fires when the table outgrows a given terminal, because
    /// that crossing is not an event: `bindings_window` says why the screen is
    /// the only ceiling, and `every_binding_is_drawn_or_counted_at_every_height`
    /// beside it is what watches the growth instead, over every size of table
    /// rather than at one height.
    #[test]
    fn the_forest_is_still_drawn_around_the_bindings_window() {
        let tall = bindings().len() as u16 + 3;
        let mut forest = forest::flatten(a_grove(30));
        let tail = Tail::Silent("nothing to tail");
        let alone = screen_of(&mut forest, &tail, 80, tall, Over::Nothing).rows();
        let over = screen_of(&mut forest, &tail, 80, tall, Over::Bindings).rows();
        let window = bindings_window(Rect::new(0, 0, 80, tall), &bindings());

        assert!(
            window.height < tall && window.width < 80,
            "a window the size of the screen is the view this replaced: {window:?}"
        );

        let beside = window.x as usize;
        assert!(
            beside > 0,
            "no forest is left beside a window flush to the edge"
        );

        for (n, (row, was)) in over.iter().zip(alone.iter()).enumerate() {
            if !(window.y..window.y + window.height).contains(&(n as u16)) {
                assert_eq!(
                    row, was,
                    "row {n} is above or below the window and changed anyway"
                );
                continue;
            }
            let left: String = row.chars().take(beside).collect();
            assert_eq!(
                left,
                was.chars().take(beside).collect::<String>(),
                "the forest beside the window on row {n}"
            );
        }
    }

    /// `Clear` is what stops the trees showing between the bindings. Every
    /// row is asserted whole, so forest text surviving in the columns a
    /// shorter binding does not reach is a failure rather than a trim.
    ///
    /// On a screen tall enough for the whole table, taken from the table
    /// rather than written down: a height too short for it would cut the
    /// bottom rows off and this would stop asserting them, silently and
    /// without failing.
    #[test]
    fn no_forest_shows_through_the_bindings_window() {
        assert_eq!(
            window_inner(80, bindings().len() as u16 + 3),
            vec![
                "  Enter     show the selected bead, or focus its pane from the bead view",
                "  f         focus the selected bead's pane",
                "  Space     fold or unfold the selected node",
                "  a         show every tree, not only those with a live agent",
                "  ?         show these key bindings",
                "  r         list only ready beads, in the forest or a view; again for all",
                "  v         open the next view, keeping r; after the last, leave the views",
                "  s         cycle which copy of a bead opens, under the selected node",
                "  S         cycle which copy of a bead opens, across the whole forest",
                "  F         draw the selected bead as the only root, or put the forest back",
                "  t         hide or show the pane's output under the forest",
                "  /         find part of a bead's id or title, wherever the forest draws it",
                "  n, ^G     go to the next bead matching the search",
                "  N, ^T     go to the one before it",
                "  q, ^C     quit",
                "  Esc       close a Modal, or go back to the forest from the bead view",
                "  Tab       move to a Button, input or named bead; Enter acts on it",
                "  S-Tab     move back to the one before",
                "  m         in the bead view, comment on the bead",
                "  x         in the bead view, close the bead, with a reason",
                "  o         in the bead view, reopen the bead",
                "  R         in the bead view, respond to a bead that needs a human",
                "  X         in the bead view, dismiss a bead that needs a human",
                "  z         in the bead view, defer the bead until a date",
                "  u         in the bead view, release a claim whose agent is gone",
                "  p         in the bead view, set the bead's priority",
                "  ^R        collect from the trackers again now",
                "  e         expand the selected node and everything under it",
                "  E         expand the whole forest",
                "  c         collapse the selected node and everything under it",
                "  C         collapse the whole forest",
                "  d         restore the default folds under the selected node",
                "  D         restore the default folds across the whole forest",
                "  y         copy the selected bead's id to the clipboard",
                "  Down, j   move down one row",
                "  Up, k     move up one row",
                "  Right, l  expand, or move to the first child when it is already expanded",
                "  Left, h   collapse, or move to the parent when it is already collapsed",
                "  ^D, PgDn  move down half a screen",
                "  ^U, PgUp  move up half a screen",
                "  Home, g   move to the first row",
                "  End, G    move to the last row",
                "  Enter     while searching, stay on the bead the search has gone to",
                "  Esc       while searching, stop and put the forest back",
                "  Left      while searching, move back one character",
                "  Right     while searching, move on one character",
                "  Home, ^A  while searching, move to the start",
                "  End, ^E   while searching, move to the end",
                "  BkSp      while searching, delete the character before the cursor",
                "  Delete    while searching, delete the character at the cursor",
                "  ^W        while searching, delete the word before the cursor",
                "  ^U        while searching, delete everything before the cursor",
                "  ^K        while searching, delete everything from the cursor on",
            ]
        );
    }

    /// A window two columns narrower than the screen it sits in, on the
    /// narrowest screen anyone uses. `q, ^C quit` is the line that must
    /// survive: a reader who cannot find it is stuck.
    ///
    /// Tall enough for the whole table, taken from the table rather than
    /// written down, because this is about what forty columns cost and a
    /// height that has to be revisited when a binding is added would answer
    /// about the rows instead.
    #[test]
    fn a_forty_column_screen_keeps_the_keys_and_cuts_only_what_it_must() {
        let tall = bindings().len() as u16 + 3;
        let window = bindings_window(Rect::new(0, 0, 40, tall), &bindings());
        assert_eq!(
            window.width, 40,
            "a window wider than the screen has to clamp"
        );

        let drawn = window_inner(40, tall);

        assert_eq!(row_naming(&drawn, "q, ^C"), "  q, ^C     quit");
        assert_eq!(
            drawn[0], "  Enter     show the selected bead,…",
            "a line too long for forty columns, cut with the cut marked"
        );
        assert_eq!(
            row_naming(&drawn, "Right, l"),
            "  Right, l  expand, or move to the …"
        );
        assert_eq!(
            drawn.len(),
            bindings().len(),
            "a narrow screen loses no rows"
        );
    }

    /// The one drawn row whose keys are the ones named, whichever row that
    /// turns out to be.
    fn row_naming<'a>(drawn: &'a [String], keys: &str) -> &'a str {
        drawn
            .iter()
            .find(|row| row.trim_start().starts_with(keys))
            .unwrap_or_else(|| panic!("no row names {keys}: {drawn:#?}"))
    }

    /// The shorter of the two heights where the tail band is one row: a
    /// forest of two rows, the band, and the keys. A band one row high holds
    /// the rule naming the pane and nothing under it, because the row a line
    /// beneath the rule would go on is the key bar.
    ///
    /// Both guarded arms are drawn, since they are two guards: the band
    /// saying it has nothing to tail, and the band saying it is reading.
    #[test]
    fn a_four_row_screen_keeps_its_key_bar_under_a_tail_that_is_silent_or_reading() {
        the_key_bar_survives_a_one_row_band(4);
    }

    /// The taller of the two: one row more of forest and the same band, so
    /// the rule is met at both heights rather than skirted at one.
    #[test]
    fn a_five_row_screen_keeps_its_key_bar_under_a_tail_that_is_silent_or_reading() {
        the_key_bar_survives_a_one_row_band(5);
    }

    fn the_key_bar_survives_a_one_row_band(height: u16) {
        let silent = "the line a silent band would write";
        let reading = "reading that pane";
        for (tail, line) in [
            (Tail::Silent(silent), silent),
            (
                Tail::Reading {
                    pane: pane_key(A_SELECTED_PANE),
                },
                reading,
            ),
        ] {
            let mut forest = forest::flatten(a_grove(2));
            let screen = screen_of(&mut forest, &tail, 120, height, Over::Nothing).rows();

            assert_eq!(
                screen.last().expect("a screen with rows on it").trim_end(),
                key_row(),
                "a {height}-row screen lost its key bar under {tail:?}: {screen:#?}"
            );
            assert!(
                screen.iter().all(|row| !row.contains(line)),
                "a band one row high wrote its line on a {height}-row screen \
                 under {tail:?}: {screen:#?}"
            );
        }
    }

    /// A tree with enough beads under it that a half-screen motion has room
    /// to land somewhere that says how far it moved.
    fn a_grove(beads: usize) -> Snapshot {
        a_grove_of((1..=beads).collect())
    }

    /// The same grove, with its children in the order a tracker would report
    /// them after every one of them changed priority.
    fn a_grove_reordered(beads: usize) -> Snapshot {
        a_grove_of((1..=beads).rev().collect())
    }

    fn a_grove_of(children: Vec<usize>) -> Snapshot {
        let bead = |id: String| Node {
            project: "grove".to_string(),
            id,
            title: "a bead in the grove".to_string(),
            status: Status::InProgress,
            issue_type: "task".to_string(),
            priority: 2,
            ready: true,
            blocked_by: Vec::new(),
            started_at: None,
            closed_at: None,
            badges: Vec::new(),
            undrawn: Vec::new(),
            agent: None,
            watching: crate::model::watching::Watching::nobody(),
            watched_by: Some(Vec::new()),
            anomalies: Vec::new(),
            orphaned_dependencies: Vec::new(),
            row: Printed::saying("", ""),
            created_by: None,
            assignee: None,
            labels: Vec::new(),
            views: Vec::new(),
            created_at: None,
            updated_at: None,
            defer_until: None,
            due_at: None,
            lease_expires_at: None,
            metadata: Default::default(),
            metadata_not_strings: Default::default(),
            project_repo: None,
            parent: None,
            depends_on: Vec::new(),
            children: Vec::new(),
            blocks: Vec::new(),
        };

        let mut beads = vec![bead("grv-1".to_string())];
        beads.extend(children.iter().map(|n| bead(format!("grv-1.{n}"))));
        let mut links = vec![(1..beads.len())
            .map(|bead| Link {
                bead,
                edge: Edge::ParentChild,
                first: true,
            })
            .collect()];
        links.resize(beads.len(), Vec::new());

        let tree = Arc::new(Tree {
            project: "grove".to_string(),
            root: "grv-1".to_string(),
            title: "a tree with a great many beads".to_string(),
            counts: Counts {
                total: children.len(),
                finished: 0,
                live_agents: 0,
                anomalies: 0,
            },
            tracker: TrackerState::Ok,
            beads,
            children: links,
            orphaned_dependencies: Vec::new(),
            cycles: Vec::new(),
        });

        Snapshot {
            filter: Filter::All,
            trees: vec![Arc::clone(&tree)],
            collected: vec![tree],
            ..a_snapshot_of(Vec::new())
        }
    }

    fn a_snapshot_of(trees: Vec<Arc<Tree>>) -> Snapshot {
        Snapshot {
            generated_at: Utc::now(),
            agents: a_provider(ProviderState::Answering),
            filter: Filter::LiveAgents,
            trees: trees.clone(),
            hidden_trees: Vec::new(),
            failed_projects: Vec::new(),
            unattributed: Vec::new(),
            unconfigured: Vec::new(),
            conflicts: Vec::new(),
            projects_named_without_git: Vec::new(),
            unanswered_by_the_watcher: Vec::new(),
            behind_the_journal: Vec::new(),
            watcher_down: false,
            watched_by_unknown: Vec::new(),
            read_at: BTreeMap::new(),
            vouched_elsewhere: Default::default(),
            speaks_until: BTreeMap::new(),
            agents_listed_at: None,
            agents_due_at: None,
            read_for_a_pane: BTreeSet::new(),
            collected: trees,
            out_of_focus: Arc::default(),
            projects: vec!["grove".to_string()],
            views: Vec::new(),
            scope: Scope::default(),
        }
    }

    /// One frame, drawn as `paint` draws it, on a session with nothing to
    /// say at its foot but the keys and whatever the reader just copied.
    /// What the reader's last keystroke left on the foot: what it came to,
    /// and what they have typed into the prompt while one is up. One argument
    /// because they are one row's worth of the same thing — the press the
    /// reader has just made — and because the frame takes enough already.
    #[derive(Default)]
    struct Pressed<'a> {
        said: Option<&'a Said>,
        prompt: Option<&'a Query>,
    }

    #[allow(clippy::too_many_arguments)]
    fn painted(
        forest: &mut Forest,
        tail: &Tail,
        tail_band: TailBand,
        over: Over<'_>,
        pressed: Pressed<'_>,
        collecting: &[Awaited],
        lapsed: &[String],
        width: u16,
        height: u16,
    ) -> Painted {
        Painted::drawn_by(width, height, |frame| {
            paint_over(
                frame, forest, tail, tail_band, over, pressed, collecting, lapsed,
            );
        })
    }

    /// The screen `painted` reads, drawn onto `frame`.
    #[allow(clippy::too_many_arguments)]
    fn paint_over(
        frame: &mut Frame,
        forest: &mut Forest,
        tail: &Tail,
        tail_band: TailBand,
        over: Over<'_>,
        pressed: Pressed<'_>,
        collecting: &[Awaited],
        lapsed: &[String],
    ) {
        let keys = keys_under(&over, forest);
        let foot = draw::Foot {
            standing: &[],
            said: pressed.said,
            prompt: pressed.prompt.map(|query| draw::Prompt {
                asks: phrase::SEEKING,
                query,
                obscured: false,
            }),
            keys: &keys,
        };
        paint(
            frame,
            forest,
            &Layout::default(),
            draw::Band {
                tail,
                background: Background::Dark,
            },
            tail_band,
            over,
            foot,
            collecting,
            lapsed,
            an_instant(),
        );
    }

    fn screen_of(
        forest: &mut Forest,
        tail: &Tail,
        width: u16,
        height: u16,
        over: Over<'_>,
    ) -> Painted {
        painted(
            forest,
            tail,
            TailBand::Shown,
            over,
            Pressed::default(),
            &[],
            &[],
            width,
            height,
        )
    }

    /// The screen with the bead view up, drawn from the view the screen is
    /// holding rather than a fresh one, so a motion between two draws is a
    /// motion of the same view.
    fn bead_view(shown: &mut Shown, width: u16, height: u16) -> Vec<String> {
        let (forest, tail, show) = (&mut shown.forest, &shown.tail, &mut shown.show);
        let surface_key = shown.drawing.surface_key.as_deref();
        let pictures = shown.pictured.held();
        screen_of(
            forest,
            tail,
            width,
            height,
            Over::Bead(show, surface_key, None, pictures, &shown.unread),
        )
        .rows()
    }

    /// What the screen with the bead view up sends a terminal, escape
    /// sequences and all.
    fn bead_view_sent(shown: &mut Shown, width: u16, height: u16) -> String {
        let (forest, tail, show) = (&mut shown.forest, &shown.tail, &mut shown.show);
        let surface_key = shown.drawing.surface_key.as_deref();
        let pictures = shown.pictured.held();
        let sent = sent_by(width, height, |frame| {
            paint_over(
                frame,
                forest,
                tail,
                TailBand::Shown,
                Over::Bead(show, surface_key, None, pictures, &shown.unread),
                Pressed::default(),
                &[],
                &[],
            );
        });
        String::from_utf8(sent).expect("a draw sends text")
    }

    /// The same screen with a collection in flight, so a project line the
    /// collection names says what it is doing.
    fn screen_collecting(
        forest: &mut Forest,
        tail: &Tail,
        collecting: &[Awaited],
        width: u16,
        height: u16,
    ) -> Painted {
        painted(
            forest,
            tail,
            TailBand::Shown,
            Over::Nothing,
            Pressed::default(),
            collecting,
            &[],
            width,
            height,
        )
    }

    /// `bdi-7ao.51`, on the screen a reader is looking at rather than in any
    /// one of the cells beneath it: a collection that has stopped answering is
    /// drawn as having stopped, where one still under way turns.
    ///
    /// The two are asserted together and from one fixture, because the defect
    /// was never that either state drew wrongly — it was that they drew the
    /// same, and a test that only knew what a hung tracker looks like could
    /// not have told.
    #[test]
    fn a_screen_says_which_of_its_projects_have_stopped_answering() {
        let mut snapshot = a_grove(2);
        snapshot.read_at.insert(
            "grove".to_string(),
            an_instant() - chrono::TimeDelta::seconds(30),
        );
        let mark = |asked_at| {
            let mut forest = forest::flatten(snapshot.clone());
            let row = screen_collecting(
                &mut forest,
                &Tail::Silent("nothing to tail"),
                &[reading(Wanted::Everything, asked_at)],
                60,
                10,
            )
            .rows()[0]
                .clone();
            assert!(row.contains("grove"), "the project's own line: {row:?}");
            row
        };

        assert!(
            mark(an_instant() - PATIENCE).contains("⠿ 30s ago"),
            "a collection past its patience: {:?}",
            mark(an_instant() - PATIENCE)
        );
        assert!(
            !mark(an_instant()).contains('⠿'),
            "a collection just asked for: {:?}",
            mark(an_instant())
        );
    }

    /// On the screen a reader is looking at, a project nothing vouches for any
    /// more is drawn as lapsed, where one something covers is drawn as read.
    /// From one fixture, because what this guards is the two drawing alike.
    #[test]
    fn a_screen_says_which_of_its_projects_nothing_vouches_for() {
        let mut snapshot = a_grove(2);
        snapshot.read_at.insert(
            "grove".to_string(),
            an_instant() - chrono::TimeDelta::seconds(30),
        );
        let row = |lapsed: &[String]| {
            let mut forest = forest::flatten(snapshot.clone());
            painted(
                &mut forest,
                &Tail::Silent("nothing to tail"),
                TailBand::Shown,
                Over::Nothing,
                Pressed::default(),
                &[],
                lapsed,
                60,
                10,
            )
            .rows()[0]
                .clone()
        };

        let lapsed = row(&["grove".to_string()]);
        assert!(lapsed.contains("? 30s ago"), "{lapsed:?}");
        let covered = row(&[]);
        assert!(covered.contains("✓ 30s ago"), "{covered:?}");
    }

    /// Being told again which projects have lapsed is not a change, for the
    /// reason a collection named again is not: the frame it would put back
    /// is the frame already there.
    #[test]
    fn the_projects_lapsed_are_said_once_and_until_they_change() {
        let mut shown = shown(a_snapshot());
        let arkham = ["arkham".to_string()];

        assert!(!shown.lapsed(&[]), "nothing had lapsed to begin with");
        assert!(shown.lapsed(&arkham));
        assert!(!shown.lapsed(&arkham), "and it is said only once");
        assert!(shown.lapsed(&[]), "and back to covered");
    }

    /// Nothing on screen shows that `^D` moved by the wrong amount, so the
    /// frame is what says the forest was told how tall it is.
    #[test]
    fn a_frame_tells_the_forest_how_far_a_half_screen_is() {
        let mut forest = an_open_grove(30);

        forest.apply(Action::Move(Motion::HalfScreenDown));
        assert_eq!(
            forest.selected_line(),
            2,
            "a forest no frame has measured has no band to halve, so it moves \
             a row rather than nowhere"
        );

        let mut forest = an_open_grove(30);
        screen_of(
            &mut forest,
            &Tail::Silent("nothing to tail"),
            60,
            24,
            Over::Nothing,
        )
        .rows();
        forest.apply(Action::Move(Motion::HalfScreenDown));

        assert_eq!(
            forest.selected_line(),
            9,
            "half of the sixteen rows the forest was given, not half the frame"
        );
    }

    /// The provider, remembering what it was asked and answering nothing.
    ///
    /// Nothing here answers, because nothing in `Shown` waits for an answer:
    /// what the provider said arrives through `tailed`, and a test hands it one
    /// itself, whenever it likes and about whichever pane it likes.
    #[derive(Clone, Default)]
    struct Asking {
        reads: Arc<Mutex<Vec<String>>>,
        focuses: Arc<Mutex<Vec<String>>>,
        /// Each watch as it began, and `-` for each time one was ended.
        watches: Arc<Mutex<Vec<String>>>,
        /// How many reads had been asked for each time reading was done with.
        done_after: Arc<Mutex<Vec<usize>>>,
    }

    impl Asking {
        fn done_after(&self) -> Vec<usize> {
            self.done_after
                .lock()
                .expect("no test panics holding this")
                .clone()
        }

        fn watches(&self) -> Vec<String> {
            self.watches
                .lock()
                .expect("no test panics holding this")
                .clone()
        }

        fn reads(&self) -> Vec<String> {
            self.reads
                .lock()
                .expect("no test panics holding this")
                .clone()
        }

        fn focuses(&self) -> Vec<String> {
            self.focuses
                .lock()
                .expect("no test panics holding this")
                .clone()
        }
    }

    impl Panes for Asking {
        fn read(&self, pane: &PaneKey, lines: u16) {
            self.reads
                .lock()
                .expect("no test panics holding this")
                .push(format!("{} {lines}", pane.id));
        }

        fn focus(&self, pane: &PaneKey) {
            self.focuses
                .lock()
                .expect("no test panics holding this")
                .push(pane.id.clone());
        }

        fn watch(&self, pane: &PaneKey) {
            self.watches
                .lock()
                .expect("no test panics holding this")
                .push(pane.id.clone());
        }

        fn unwatch(&self) {
            self.watches
                .lock()
                .expect("no test panics holding this")
                .push("-".to_string());
        }

        fn done_reading(&self) {
            let reads = self.reads().len();
            self.done_after
                .lock()
                .expect("no test panics holding this")
                .push(reads);
        }
    }

    /// What the provider said about a pane it read.
    fn read(pane: &str, lines: &[&str]) -> Answer {
        Answer::Read {
            pane: pane_key(pane),
            read: Ok(lines.iter().map(|line| (*line).to_string()).collect()),
        }
    }

    impl Rows for Shown {
        fn rows(&self) -> usize {
            self.forest.rows()
        }
    }

    /// Press down until the selection is on the last row, and say how many
    /// presses moved it.
    fn to_the_last_row(shown: &mut Shown) -> usize {
        let rows = shown.rows();
        let from = shown.forest.selected_line();

        let moved = walk::until(
            shown,
            |shown| shown.forest.selected_line() + 1 == rows,
            |shown| {
                shown.apply(Action::Move(Motion::NextRow));
            },
            |shown| {
                format!(
                    "a walk from row {from} of {rows} stopped at row {}",
                    shown.forest.selected_line()
                )
            },
        );

        assert_eq!(
            moved,
            rows - 1 - from,
            "a walk from row {from} of {rows} reaches the last row in one press per row after it"
        );
        moved
    }

    /// Press the key at `code` the way the loop presses it: through the
    /// table, so a test here fails when the key is bound to nothing.
    fn press(shown: &mut Shown, code: KeyCode) -> bool {
        let asked = action(key(code)).unwrap_or_else(|| panic!("{code:?} is bound to nothing"));
        shown.apply(asked)
    }

    /// The provider refusing to bring a pane to the front.
    fn refused(pane: &str) -> Answer {
        Answer::Focused {
            pane: pane_key(pane),
            focused: Err(a_refusal()),
        }
    }

    fn a_refusal() -> RunFailure {
        RunFailure {
            kind: FailureKind::NoPane,
            program: "a provider".to_string(),
            detail: "the test said so".to_string(),
            unreadable: None,
            ran: None,
        }
    }

    /// The grove with its root opened by hand. Nobody is working in it and
    /// nothing is wrong with it, so the fold default rests it as its header,
    /// and what these tests are about is the rows under it.
    /// The grove with its tree open, which is how it rests: every bead in it
    /// is ready and the fold opens down to ready work. Asserted rather than
    /// toggled, because a toggle over a tree already open shuts it and takes
    /// every row under the header with it.
    fn an_open_grove(beads: usize) -> forest::Forest {
        let forest = forest::flatten(a_grove(beads));
        assert_eq!(
            forest.lines()[0].folded,
            Some(true),
            "the grove's beads are ready, so its tree rests open"
        );
        forest
    }

    /// How long the band waits after an answer before asking for its pane
    /// again, for every screen here. Never slept: the tests that are about
    /// it hand the screen instants a chosen distance apart.
    const EVERY: Duration = Duration::from_millis(250);

    /// How far a notch moves every screen here, unless its own subject is
    /// the setting that says so.
    const A_NOTCH: usize = 3;

    /// A config settling exactly what every screen here already draws to, so
    /// a test whose subject is the foot is a test about the foot alone.
    fn the_config_in_force() -> Config {
        Config::naming(Vec::new())
    }

    /// What every screen here draws to, unless its own subject is one of the
    /// settings.
    fn drawing() -> Drawing {
        Drawing {
            tail_every: EVERY,
            background: Background::Dark,
            notch: A_NOTCH,
            layout: Layout::default(),
            crops: config::Tail::default(),
            surface_key: Some(SURFACE_KEY.to_string()),
        }
    }

    /// The key every screen here reads a bead's A2UI surface from.
    const SURFACE_KEY: &str = "a2ui_surface";

    fn shown(snapshot: Snapshot) -> Shown {
        Shown::of(
            snapshot,
            Box::new(Asking::default()),
            Box::new(io::sink()),
            Box::new(Writing::default()),
            Box::new(Opening::default()),
            Box::new(Asked::default()),
            Vec::new(),
            drawing(),
            nothing_said(),
            an_instant(),
            Box::new(Unfetched),
        )
    }

    /// The same, over a run that settled something about itself before its
    /// first collection, opened at the instant the caller names. Both matter
    /// together: what a startup notice does is measured from when the run
    /// started, so a screen whose start is not chosen cannot be asked about
    /// it.
    fn shown_saying(snapshot: Snapshot, at_startup: Vec<Notice>, started: DateTime<Utc>) -> Shown {
        Shown::of(
            snapshot,
            Box::new(Asking::default()),
            Box::new(io::sink()),
            Box::new(Writing::default()),
            Box::new(Opening::default()),
            Box::new(Asked::default()),
            Vec::new(),
            drawing(),
            at_startup,
            started,
            Box::new(Unfetched),
        )
    }

    /// The same, with the record of what the provider was asked kept beside it.
    fn shown_asking(snapshot: Snapshot) -> (Shown, Asking) {
        shown_asking_every(snapshot, EVERY)
    }

    /// The same again, waiting a gap of the caller's choosing rather than the
    /// one every other screen here waits.
    fn shown_asking_every(snapshot: Snapshot, every: Duration) -> (Shown, Asking) {
        let panes = Asking::default();
        (
            Shown::of(
                snapshot,
                Box::new(panes.clone()),
                Box::new(io::sink()),
                Box::new(Writing::default()),
                Box::new(Opening::default()),
                Box::new(Asked::default()),
                Vec::new(),
                Drawing {
                    tail_every: every,
                    ..drawing()
                },
                nothing_said(),
                an_instant(),
                Box::new(Unfetched),
            ),
            panes,
        )
    }

    /// The screen opens on a snapshot already collected, so there is nothing
    /// to say is running. Opening on a collection would set a mark turning on
    /// every project line that only the next refresh could take off.
    #[test]
    fn a_screen_opens_over_a_collection_that_has_already_finished() {
        assert_eq!(shown(a_snapshot()).collecting, []);
    }

    /// What is being read and since when, not whether something is: each
    /// project line answers for its own rows, so the screen is told the
    /// collection's own `Wanted` and asks that which projects it names — and
    /// the instant beside it, so a line can say the tracker has stopped
    /// answering rather than that a collection is under way.
    #[test]
    fn a_screen_holds_what_the_collection_in_flight_is_reading_and_since_when() {
        let mut shown = shown(a_snapshot());
        let reading_arkham = reading(arkham(), an_instant());

        shown.collecting(std::slice::from_ref(&reading_arkham));
        assert_eq!(shown.collecting, [reading_arkham]);

        shown.collecting(&[]);
        assert_eq!(shown.collecting, []);
    }

    /// The loop draws on a change and this is what it asks. Told again what
    /// it already says, the screen is no different and a redraw would put
    /// the same frame back — which a collection queued behind another does
    /// whenever the two name the same projects.
    #[test]
    fn a_screen_told_again_what_it_already_says_reports_no_change() {
        let mut shown = shown(a_snapshot());
        let at = an_instant();

        assert!(
            shown.collecting(&[reading(arkham(), at)]),
            "None to one project"
        );
        assert!(
            !shown.collecting(&[reading(arkham(), at)]),
            "the same collection again"
        );
        assert!(
            shown.collecting(&[reading(ferry(), at)]),
            "one project to another"
        );
        assert!(shown.collecting(&[]), "and back to nothing running");
        assert!(!shown.collecting(&[]), "which is also said only once");
    }

    /// A fresh collection of the projects the last one named is not the same
    /// collection, whatever it names: its wait starts over, and a line that
    /// went on counting from the first ask would report the tracker as having
    /// stopped answering seconds into a collection that had only just begun.
    #[test]
    fn a_screen_told_of_a_new_collection_of_the_same_projects_reports_a_change() {
        let mut shown = shown(a_snapshot());
        let at = an_instant();

        assert!(shown.collecting(&[reading(arkham(), at)]));
        assert!(shown.collecting(&[reading(arkham(), at + chrono::TimeDelta::seconds(1))]));
    }

    /// `codex review` on this change, and it is right: the foot said
    /// `collected 10:21:44`, which is true for as long as it is on the
    /// screen. An age is not. A `bdi` whose projects are all reported for
    /// polls nothing, so with no work moving it would sit saying `0s ago`
    /// for as long as the reader left it.
    #[test]
    fn a_screen_at_rest_over_a_read_goes_stale_and_says_when() {
        let mut snapshot = a_snapshot();
        let read = an_instant();
        snapshot.read_at.insert("dunwich".to_string(), read);

        let shown = shown(snapshot);

        assert_eq!(
            shown.holds_for(read + chrono::TimeDelta::milliseconds(250)),
            Some(Duration::from_millis(750)),
            "the second it is saying is three quarters over"
        );
    }

    /// The soonest of them, because the newest read is the one whose words
    /// change first and the line must not be wrong in between.
    #[test]
    fn a_screen_holds_only_as_long_as_its_newest_read_does() {
        let mut snapshot = a_snapshot();
        let read = an_instant();
        snapshot.read_at.insert("ferry".to_string(), read);
        snapshot
            .read_at
            .insert("dunwich".to_string(), read - chrono::TimeDelta::hours(2));

        let shown = shown(snapshot);

        assert_eq!(
            shown.holds_for(read + chrono::TimeDelta::seconds(4)),
            Some(Duration::from_secs(1)),
            "the four-second-old read, not the two-hour-old one"
        );
    }

    /// With nothing read there is no age on the screen, so the mark turning
    /// is the whole of what expires.
    #[test]
    fn a_screen_with_a_collection_on_it_and_no_age_holds_for_one_frame() {
        let mut shown = shown(a_snapshot());
        shown.collecting(&[reading(arkham(), an_instant())]);

        assert_eq!(shown.holds_for(an_instant()), Some(phrase::FRAME));
    }

    /// The other end of the same case, and the one a reviewer reads as the
    /// deadline failing to fire: a first collection that never answers leaves
    /// a still mark over no rows, and there is nothing in that cell for time
    /// alone to falsify. What carried the screen across the deadline was the
    /// turning mark, which was still running up to it.
    #[test]
    fn a_screen_whose_first_collection_stopped_answering_has_nothing_left_to_expire() {
        let mut shown = shown(a_snapshot());
        let asked_at = an_instant();
        shown.collecting(&[reading(arkham(), asked_at)]);

        assert_eq!(
            shown.holds_for(asked_at + chrono::TimeDelta::seconds(30)),
            None
        );
    }

    /// And with rows on the screen, a hung tracker comes off the frame clock
    /// and onto the age's. The mark has stopped moving, so redrawing it 12
    /// times a second for however long the tracker stays quiet would be
    /// wakeups for a screen that cannot change.
    #[test]
    fn a_hung_tracker_is_redrawn_for_its_rows_age_rather_than_for_a_still_mark() {
        let mut snapshot = a_snapshot();
        let read = an_instant();
        snapshot.read_at.insert("arkham".to_string(), read);
        let mut shown = shown(snapshot);
        shown.collecting(&[reading(arkham(), read)]);

        assert_eq!(
            shown.holds_for(read + chrono::TimeDelta::seconds(30)),
            Some(Duration::from_secs(1)),
            "the age turning over, not the frame the mark has stopped on"
        );
    }

    /// `bdi-7ao.58`: the age stays on the line under the turning mark, so it
    /// goes on expiring under it. A screen that held for a whole frame
    /// whenever a collection ran would leave `0s ago` on it into its second
    /// second — the mark turning the whole time and saying nothing about the
    /// age beside it.
    #[test]
    fn a_collection_in_flight_does_not_stop_the_ages_beneath_it_running_out() {
        let mut snapshot = a_snapshot();
        let read = an_instant();
        snapshot.read_at.insert("arkham".to_string(), read);
        let mut shown = shown(snapshot);
        shown.collecting(&[reading(arkham(), read)]);

        assert_eq!(
            shown.holds_for(read + chrono::TimeDelta::milliseconds(970)),
            Some(Duration::from_millis(30)),
            "the age turns over inside the frame the mark is on"
        );
    }

    /// And the other way: an age that is not going to change for another day
    /// leaves the turning mark deciding when the screen is next due.
    #[test]
    fn a_collection_over_day_old_rows_is_redrawn_for_the_mark_rather_than_the_age() {
        let mut snapshot = a_snapshot();
        let read = an_instant();
        let now = read + chrono::TimeDelta::seconds(86_400);
        snapshot.read_at.insert("arkham".to_string(), read);
        let mut shown = shown(snapshot);
        shown.collecting(&[reading(arkham(), now)]);

        assert_eq!(shown.holds_for(now), Some(phrase::FRAME));
    }

    /// Nothing read and nothing running: there is no age on the screen, so
    /// there is nothing for time alone to falsify and no reason to wake.
    #[test]
    fn a_screen_no_project_has_been_read_for_stays_true_however_long_it_is_left() {
        assert_eq!(shown(a_snapshot()).holds_for(an_instant()), None);
    }

    /// Where the cursor is, by the bead its line carries. `Forest` does not
    /// answer this: a tree's header line carries its root, so a caller that
    /// read the key without telling a header from a bead would tail the root
    /// of whatever tree the cursor's header stands for.
    fn cursor(shown: &Shown) -> Option<&BeadKey> {
        let forest = &shown.forest;
        forest.lines()[forest.selected_line()].bead()
    }

    fn bead(project: &str, id: &str) -> BeadKey {
        BeadKey {
            project: project.to_string(),
            id: id.to_string(),
        }
    }

    /// The band as drawn, not the selected index: a selection restored into a
    /// viewport that scrolled back to the top is the same bug wearing a
    /// different hat, and only the rows show the difference.
    fn forest_band(shown: &mut Shown, width: u16, height: u16) -> Vec<String> {
        let bands = draw::regions(
            Rect::new(0, 0, width, height),
            shown.forest.lines().len(),
            TailBand::Shown,
        );
        let rows = screen_of(&mut shown.forest, &shown.tail, width, height, Over::Nothing).rows();
        rows[..bands.forest.height as usize].to_vec()
    }

    /// The pane on the row a staffed grove opens with.
    const A_SELECTED_PANE: &str = "w:p0";

    /// The same grove with every bead saying something of itself, so the
    /// bead view has something to show that no row of the forest carries.
    fn a_described_grove(beads: usize) -> Snapshot {
        let mut snapshot = a_grove(beads);
        for tree in &mut snapshot.collected {
            let tree = Arc::make_mut(tree);
            for node in &mut tree.beads {
                node.row = Printed::saying(&format!("what {} is about", node.id), "");
            }
        }
        snapshot.trees = snapshot.collected.clone();
        snapshot
    }

    /// The rows of the page the bead window draws, trimmed, with the forest
    /// around it and the blank row over the head left out.
    fn bead_page(shown: &mut Shown, width: u16, height: u16) -> Vec<String> {
        let rows = bead_view(shown, width, height);
        let window = window_of(&rows);
        let (x, y) = (window.x as usize, window.y as usize);
        rows[y + 2..y + window.height as usize - 1]
            .iter()
            .map(|row| {
                row.chars()
                    .skip(x + 1)
                    .take(window.width as usize - 2)
                    .collect::<String>()
                    .trim()
                    .to_string()
            })
            .collect()
    }

    /// The bead window's rectangle on the screen, by its corners: the title
    /// row's `┌` and `┐`, and the `└` beneath the first in the rows below.
    /// The forest's own `└──` connectors sit elsewhere on their rows, and it draws
    /// no `┌` at all.
    fn window_of(rows: &[String]) -> Rect {
        let y = rows
            .iter()
            .position(|row| row.contains('┌'))
            .expect("the bead window's top edge is on the screen");
        let top: Vec<char> = rows[y].chars().collect();
        let x = top.iter().position(|c| *c == '┌').unwrap();
        let right = top.iter().rposition(|c| *c == '┐').unwrap();
        let bottom = rows[y + 1..]
            .iter()
            .position(|row| row.chars().nth(x) == Some('└'))
            .map(|n| y + 1 + n)
            .expect("the bead window's bottom edge is on the screen");
        Rect::new(
            x as u16,
            y as u16,
            (right - x + 1) as u16,
            (bottom - y + 1) as u16,
        )
    }

    /// The bead, with a bead row selected: Enter shows what `bd show` would
    /// say of it, from the rows `bdi` already holds — the fields the bead
    /// lists, and nothing a row of the forest could have carried.
    #[test]
    fn enter_on_a_bead_row_shows_the_bead() {
        let mut shown = shown(a_described_grove(6));
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1")));

        assert!(shown.apply(Action::ShowBead));

        let inner = bead_page(&mut shown, 80, 24);
        assert_eq!(inner[0], "◐ grv-1  a bead in the grove");
        assert!(inner.contains(&"DESCRIPTION".to_string()), "{inner:#?}");
        assert!(
            inner.contains(&"what grv-1 is about".to_string()),
            "{inner:#?}"
        );
    }

    /// The described grove, with an A2UI surface on its root under the key
    /// every screen here reads.
    fn a_surfaced_grove(beads: usize) -> Snapshot {
        let surface = r#"{"version":"1.0","createSurface":{"surfaceId":"grv-1",
            "catalogId":"https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components":[{"id":"root","component":"Text","text":"Fell the old oak?"}]}}"#;
        let mut snapshot = a_described_grove(beads);
        for tree in &mut snapshot.collected {
            let tree = Arc::make_mut(tree);
            tree.beads[0]
                .metadata
                .insert(SURFACE_KEY.to_string(), surface.to_string());
        }
        snapshot.trees = snapshot.collected.clone();
        snapshot
    }

    /// The window draws a bead's surface and its description together, so
    /// there is nothing for a key to swap between, and `i` is bound to
    /// nothing.
    #[test]
    fn i_is_bound_to_nothing() {
        assert_eq!(action(key(KeyCode::Char('i'))), None);
    }

    /// A grove of the one bead `fixture` names, saying `description` and
    /// storing `fixture`'s surface under the key every screen here reads.
    fn a_grove_holding(fixture: &Fixture, description: &str) -> Snapshot {
        let mut snapshot = a_grove_of(Vec::new());
        for tree in &mut snapshot.collected {
            let tree = Arc::make_mut(tree);
            tree.root = fixture.bead().to_string();
            let bead = &mut tree.beads[0];
            bead.id = fixture.bead().to_string();
            bead.row = Printed::saying(description, "");
            bead.metadata
                .insert(SURFACE_KEY.to_string(), fixture.stored.clone());
        }
        snapshot.trees = snapshot.collected.clone();
        snapshot
    }

    /// The bead window opened over the bead the fixture `name` names, with
    /// a frame drawn, on a screen whose config names the grove, so a write
    /// finds its tracker. The bead awaits a human where `labels` says so.
    /// What the screen writes and opens is kept beside it.
    fn pressing(name: &str, labels: &[&str]) -> (Shown, Writing, Opening) {
        let snapshot = labelled_grove(name, labels);
        let grove: Project =
            toml::from_str("name = \"grove\"\npath = \"/srv/work/grove\"").expect("a project");
        let (writing, opening) = (Writing::default(), Opening::default());
        let mut shown = Shown::of(
            snapshot,
            Box::new(Asking::default()),
            Box::new(io::sink()),
            Box::new(writing.clone()),
            Box::new(opening.clone()),
            Box::new(Asked::default()),
            vec![grove],
            drawing(),
            nothing_said(),
            an_instant(),
            Box::new(Unfetched),
        );
        assert!(shown.apply(Action::ShowBead));
        bead_view(&mut shown, 120, 40);
        (shown, writing, opening)
    }

    /// The grove holding the fixture `name`'s bead, labelled `labels`.
    fn labelled_grove(name: &str, labels: &[&str]) -> Snapshot {
        let mut snapshot = a_grove_holding(&fixture(name), "");
        for tree in &mut snapshot.collected {
            Arc::make_mut(tree).beads[0].labels = labels.iter().map(|l| l.to_string()).collect();
        }
        snapshot.trees = snapshot.collected.clone();
        snapshot
    }

    const AWAITING_A_HUMAN: &[&str] = &[NEEDS_A_HUMAN];

    fn on(id: &str, at: &[usize]) -> Pressable {
        Pressable {
            id: id.to_string(),
            at: at.to_vec(),
            choice: None,
        }
    }

    /// The controls `Tab` stops on in `shown`, for `presses` of it.
    fn stops_of_tab(shown: &mut Shown, presses: usize) -> Vec<show::Control> {
        (0..presses)
            .filter_map(|_| {
                assert!(shown.apply(Action::NextRelated));
                shown.show.on_control().cloned()
            })
            .collect()
    }

    /// `Tab` steps through each Button a press reaches, in the order the
    /// surface draws them, and comes round to the first. Where none of them
    /// answers the bead, the field for the reader's own words and its Send
    /// come after the last.
    #[test]
    fn tab_steps_through_each_button_a_press_reaches() {
        let (mut shown, ..) = pressing("list-template", AWAITING_A_HUMAN);
        assert_eq!(
            stops_of_tab(&mut shown, 3),
            [
                show::Control::Surface(on("award", &[1, 0, 3])),
                show::Control::Surface(on("award", &[1, 1, 3])),
                show::Control::Surface(on("award", &[1, 0, 3])),
            ]
        );

        let (mut shown, ..) = pressing("dismiss", AWAITING_A_HUMAN);
        ring_on(&mut shown, &on("not_ours", &[2, 0]));
        assert_eq!(
            stops_of_tab(&mut shown, 4),
            [
                show::Control::Surface(on("drop", &[2, 1])),
                show::Control::Words,
                show::Control::Send,
                show::Control::Surface(on("why", &[1])),
            ]
        );
    }

    /// The ring on a Button is drawn as the selection is, on the Button's
    /// own columns and no others.
    #[test]
    fn the_ring_on_a_button_reverses_the_button_alone() {
        let (mut shown, ..) = pressing("layout", AWAITING_A_HUMAN);
        assert!(shown.apply(Action::NextRelated));

        let painted = {
            let (forest, tail, show) = (&mut shown.forest, &shown.tail, &mut shown.show);
            let surface_key = shown.drawing.surface_key.as_deref();
            screen_of(
                forest,
                tail,
                120,
                40,
                Over::Bead(show, surface_key, None, Pictures::NONE, &shown.unread),
            )
        };
        let y = painted
            .rows()
            .iter()
            .position(|row| row.contains("[ Noted ]"))
            .expect("the Button is drawn");
        let reversed: String = painted
            .row(y)
            .into_iter()
            .filter(|run| run.style.add_modifier.contains(Modifier::REVERSED))
            .map(|run| run.said)
            .collect();

        assert_eq!(reversed, "[ Noted ]");
    }

    /// `Enter` on a Button that sends an event responds to the bead, through
    /// the write path every write from the window takes, with the answer the
    /// shared fixture gives, but for the time of the press.
    #[test]
    fn enter_on_a_button_responds_to_the_bead_with_the_fixtures_answer() {
        let (mut shown, writing, _) = pressing("layout", AWAITING_A_HUMAN);
        assert!(shown.apply(Action::NextRelated));

        assert!(shown.press());

        let made = writing.made();
        let [(project, bead, Write::Respond, given)] = made.as_slice() else {
            panic!("one response, not {made:?}");
        };
        assert_eq!((project.as_str(), bead.id.as_str()), ("grove", "ark-7d3"));
        let untimed = |answer: &str| {
            let (said, typed) = answer.rsplit_once("\na2ui-action: ").expect("two lines");
            let mut message: serde_json::Value = serde_json::from_str(typed).expect("JSON");
            message["action"]["timestamp"].take();
            (said.to_string(), message)
        };
        let wanted = fixture("layout").expect["presses"][0]["respond"]
            .as_str()
            .expect("the fixture responds")
            .to_string();
        assert_eq!(untimed(given), untimed(&wanted));
    }

    /// `Enter` on a Button whose event is `beads.dismiss` dismisses the bead,
    /// with the inputs alone as the reason where the Button's event gives no
    /// message.
    #[test]
    fn enter_on_a_dismissing_button_dismisses_the_bead() {
        let (mut shown, writing, _) = pressing("dismiss", AWAITING_A_HUMAN);
        ring_on(&mut shown, &on("drop", &[2, 1]));

        assert!(shown.press());

        assert_eq!(
            writing.made(),
            [(
                "grove".to_string(),
                bead("grove", "ark-7d8"),
                Write::Dismiss,
                "The layout as it stands:\n- Why not? (/input/why): null".to_string()
            )]
        );
    }

    /// A collection that lands between the frame and the press can leave the
    /// bead awaiting no human, and then the press writes nothing.
    #[test]
    fn a_press_on_a_bead_that_has_stopped_awaiting_a_human_writes_nothing() {
        let (mut shown, writing, _) = pressing("dismiss", AWAITING_A_HUMAN);
        ring_on(&mut shown, &on("drop", &[2, 1]));

        shown.collected(labelled_grove("dismiss", &[]));

        assert!(shown.press());
        assert_eq!(writing.made(), []);
    }

    /// A second press while bd has yet to answer the first writes nothing.
    #[test]
    fn a_press_while_a_write_to_the_bead_is_under_way_writes_nothing() {
        let (mut shown, writing, _) = pressing("dismiss", AWAITING_A_HUMAN);
        ring_on(&mut shown, &on("drop", &[2, 1]));
        assert!(shown.press());

        shown.press();

        assert_eq!(writing.made().len(), 1, "{:?}", writing.made());
    }

    /// Once bd has taken a dismissal, a press on the bead's surface writes
    /// nothing, though no read has yet shown the bead closed.
    #[test]
    fn a_press_after_bd_took_a_dismissal_writes_nothing() {
        let (mut shown, writing, _) = pressing("dismiss", AWAITING_A_HUMAN);
        ring_on(&mut shown, &on("drop", &[2, 1]));
        assert!(shown.press());
        shown.wrote(&Wrote {
            bead: bead("grove", "ark-7d8"),
            write: Write::Dismiss,
            refused: None,
            at: Utc::now(),
        });
        shown.collected(labelled_grove("dismiss", AWAITING_A_HUMAN));
        bead_view(&mut shown, 120, 40);

        shown.press();

        assert_eq!(writing.made().len(), 1, "{:?}", writing.made());
    }

    /// A read begun once bd had taken a write may land before bd's answer
    /// does, and it has caught up with the write when the answer comes.
    #[test]
    fn a_read_begun_once_bd_took_a_write_catches_up_with_it_though_it_landed_first() {
        let (mut shown, _, _) = pressing("dismiss", AWAITING_A_HUMAN);
        ring_on(&mut shown, &on("drop", &[2, 1]));
        assert!(shown.press());
        let taken: DateTime<Utc> = "2027-03-01T09:01:00Z".parse().expect("a time");
        let mut read = labelled_grove("dismiss", &[]);
        read.read_at.insert("grove".to_string(), taken);
        shown.collected(read);

        shown.wrote(&Wrote {
            bead: bead("grove", "ark-7d8"),
            write: Write::Dismiss,
            refused: None,
            at: taken,
        });

        let node = shown
            .forest
            .snapshot()
            .node(&bead("grove", "ark-7d8"))
            .expect("the bead is read");
        assert_eq!(
            shown.unread.of(node),
            crate::view::unread::Unread::AgentsUnlisted,
            "nothing is left for a read to catch up with"
        );
    }

    /// A click on a Button presses it, and the column it landed in decides
    /// which of two Buttons drawn side by side on one row that is.
    #[test]
    fn a_click_presses_the_button_under_it() {
        let (mut shown, writing, _) = pressing("dismiss", AWAITING_A_HUMAN);
        let rows = bead_view(&mut shown, 120, 40);
        let row = drawn_on(&rows, "Drop the question");
        let column = |said: &str| {
            let before = rows[usize::from(row)]
                .find(said)
                .expect("the Button is on the row");
            u16::try_from(rows[usize::from(row)][..before].chars().count()).expect("a narrow row")
        };
        assert!(
            rows[usize::from(row)].contains("[ Not ours to dredge ]"),
            "the two Buttons share a row: {rows:#?}"
        );

        let landed = shown.clicked_bead(Rect::new(0, 0, 120, 40), column("Drop"), row);

        assert_eq!(landed, Landed::Pressed);
        assert_eq!(shown.show.on_pressable(), Some(&on("drop", &[2, 1])));
        assert_eq!(
            writing.made(),
            [(
                "grove".to_string(),
                bead("grove", "ark-7d8"),
                Write::Dismiss,
                "The layout as it stands:\n- Why not? (/input/why): null".to_string()
            )]
        );
    }

    /// A click beside a Button, on the same row, presses nothing.
    #[test]
    fn a_click_beside_a_button_presses_nothing() {
        let (mut shown, writing, _) = pressing("layout", AWAITING_A_HUMAN);
        let rows = bead_view(&mut shown, 120, 40);
        let row = drawn_on(&rows, "[ Noted ]");
        let after = rows[usize::from(row)]
            .find("[ Noted ]")
            .map(|at| rows[usize::from(row)][..at].chars().count() + "[ Noted ]".len())
            .expect("the Button is on the row");

        let landed = shown.clicked_bead(
            Rect::new(0, 0, 120, 40),
            u16::try_from(after).expect("a narrow row"),
            row,
        );

        assert_eq!(landed, Landed::Nothing);
        assert_eq!(writing.made(), []);
    }

    /// A click on the window's border presses nothing, though a Button too
    /// wide for a narrow window is cut off against it.
    #[test]
    fn a_click_on_the_windows_border_presses_nothing() {
        let (mut shown, writing, _) = pressing("layout", AWAITING_A_HUMAN);
        let rows = bead_view(&mut shown, 9, 200);
        let row = drawn_on(&rows, "│   [ N │");
        let border = u16::try_from(rows[usize::from(row)].chars().count() - 1).expect("narrow");

        let landed = shown.clicked_bead(Rect::new(0, 0, 9, 200), border, row);

        assert_eq!(landed, Landed::Nothing);
        assert_eq!(writing.made(), []);
    }

    /// On a bead no `human` command answers, no Button that sends an event
    /// is one the ring stops at, so `Enter` keeps its old meaning and writes
    /// nothing.
    #[test]
    fn on_a_bead_awaiting_no_human_the_ring_passes_every_answering_button() {
        let (mut shown, writing, _) = pressing("layout", &[]);

        assert!(!shown.apply(Action::NextRelated));
        assert!(!shown.press());
        assert_eq!(writing.made(), []);
    }

    /// A Button calling `openUrl` writes nothing, so it is pressed on any
    /// bead, and `Enter` hands its link to the opener and says so.
    #[test]
    fn enter_on_a_button_opening_a_link_opens_it_on_any_bead() {
        let (mut shown, writing, opening) = pressing("open-url", &[]);
        assert!(shown.apply(Action::NextRelated));

        assert!(shown.press());

        let url = "https://charts.example.org/berths/north";
        assert_eq!(opening.opened(), [url]);
        assert_eq!(shown.said, Some(Said::Opening(url.to_string())));
        assert_eq!(writing.made(), []);
    }

    /// Put the window's ring on `target`, stepping with `Tab` and drawing a
    /// frame after each step, as a reader at the keyboard does.
    fn ring_on(shown: &mut Shown, target: &Pressable) {
        for _ in 0..20 {
            if shown.show.on_pressable() == Some(target) {
                return;
            }
            assert!(shown.apply(Action::NextRelated), "Tab moves the ring");
            bead_view(shown, 120, 40);
        }
        panic!("Tab never reached {target:?}");
    }

    fn a_choice_of(id: &str, at: &[usize], choice: usize) -> Pressable {
        Pressable {
            choice: Some(choice),
            ..on(id, at)
        }
    }

    /// Type `typed` into the entry over whatever it held, and press Enter.
    fn typed_over(shown: &mut Shown, typed: &str) {
        assert!(shown.entry.is_some(), "the entry is up");
        shown.typing(Typing::Edit(Edit::RubOutToStart));
        for glyph in typed.chars() {
            shown.typing(Typing::Edit(Edit::Character(glyph)));
        }
        assert!(shown.typing(Typing::Sought));
        assert!(shown.entry.is_none(), "Enter takes the entry down");
        bead_view(shown, 120, 40);
    }

    /// The `inputs` fixture's inputs, where the window draws them.
    const NOTE: &[usize] = &[0];
    const TOW: &[usize] = &[1];
    const BERTHS: &[usize] = &[2];
    const CREW: &[usize] = &[3];
    const START: &[usize] = &[4];
    const BOOK: &[usize] = &[5];

    /// Set the `inputs` fixture's input `component` to `value` with the
    /// window's keys: `Enter` on a CheckBox that does not hold it, on each
    /// option to choose, and on a field to type its value into the entry.
    fn set_in_the_window(shown: &mut Shown, component: &str, value: &serde_json::Value) {
        let options = |id: &str| match id {
            "berths" => vec!["north", "south", "fuel"],
            _ => vec!["day", "night"],
        };
        match component {
            "note" => {
                ring_on(shown, &on("note", NOTE));
                assert!(shown.press());
                typed_over(shown, value.as_str().expect("text"));
            }
            "tow" => {
                if value != &serde_json::json!(false) {
                    ring_on(shown, &on("tow", TOW));
                    assert!(shown.press());
                    bead_view(shown, 120, 40);
                }
            }
            "berths" | "crew" => {
                let at = if component == "berths" { BERTHS } else { CREW };
                for chosen in value.as_array().expect("a list") {
                    let choice = options(component)
                        .iter()
                        .position(|option| chosen == option)
                        .expect("an option");
                    ring_on(shown, &a_choice_of(component, at, choice));
                    assert!(shown.press());
                    bead_view(shown, 120, 40);
                }
            }
            "start" => {
                ring_on(shown, &on("start", START));
                assert!(shown.press());
                let (date, time) = value
                    .as_str()
                    .and_then(|value| value.split_once('T'))
                    .expect("a date and a time");
                typed_over(shown, &format!("{date} {}", &time[..5]));
            }
            other => panic!("the inputs fixture has no input {other}"),
        }
    }

    /// The answer `answer` with the time of its press taken out, as two
    /// parts to compare: the line said, and the action message as JSON.
    fn untimed(answer: &str) -> (String, serde_json::Value) {
        let (said, typed) = answer.rsplit_once("\na2ui-action: ").expect("two lines");
        let mut message: serde_json::Value = serde_json::from_str(typed).expect("JSON");
        message["action"]["timestamp"].take();
        (said.to_string(), message)
    }

    /// Each press the `inputs` fixture names, made in the bead window with
    /// its keys: every input it sets is edited there, then its Button is
    /// pressed, and the bead is answered with the fixture's answer. Between
    /// them the presses edit a TextField, a CheckBox, a ChoicePicker of each
    /// variant and a DateTimeInput.
    #[test]
    fn each_press_the_inputs_fixture_names_made_with_the_windows_keys_sends_its_answer() {
        let presses = fixture("inputs").expect["presses"]
            .as_array()
            .cloned()
            .expect("the fixture names presses");
        for press in presses {
            let (mut shown, writing, _) = pressing("inputs", AWAITING_A_HUMAN);
            for setting in press["set"].as_array().expect("it sets inputs") {
                let component = setting["component"].as_str().expect("names an input");
                set_in_the_window(&mut shown, component, &setting["value"]);
            }
            ring_on(&mut shown, &on("book", BOOK));
            assert!(shown.press());

            let made = writing.made();
            let [(_, bead, Write::Respond, given)] = made.as_slice() else {
                panic!("one response, not {made:?}");
            };
            assert_eq!(bead.id, "ark-7d6");
            let wanted = press["respond"].as_str().expect("the press responds");
            assert_eq!(untimed(given), untimed(wanted), "{press}");
        }
    }

    /// Stand on `control` with `Tab`.
    fn control_ringed(shown: &mut Shown, control: &show::Control) {
        for _ in 0..20 {
            if shown.show.on_control() == Some(control) {
                return;
            }
            assert!(shown.apply(Action::NextRelated), "Tab moves the ring");
            bead_view(shown, 120, 40);
        }
        panic!("Tab never reached {control:?}");
    }

    /// Type `words` into the field under the surface for the reader's own,
    /// and leave them there.
    fn words_typed(shown: &mut Shown, words: &str) {
        control_ringed(shown, &show::Control::Words);
        assert!(shown.press());
        typed_over(shown, words);
    }

    /// The one response the presses made asked for.
    fn the_response(writing: &Writing) -> String {
        match writing.made().as_slice() {
            [(_, _, Write::Respond, given)] => given.clone(),
            made => panic!("one response, not {made:?}"),
        }
    }

    /// Words typed into the field under a surface whose Buttons only dismiss
    /// are drawn there, and go with the press on a Button, after every input.
    #[test]
    fn a_press_on_a_button_sends_the_words_typed_under_the_surface() {
        let (mut shown, writing, _) = pressing("dismiss", AWAITING_A_HUMAN);
        words_typed(&mut shown, "Mind the gull's nest.");
        drawn_on(
            &bead_view(&mut shown, 120, 40),
            "Response: Mind the gull's nest.",
        );
        assert!(writing.made().is_empty(), "keeping the words sends nothing");

        ring_on(&mut shown, &on("drop", &[2, 1]));
        assert!(shown.press());

        let made = writing.made();
        let [(_, _, Write::Dismiss, reason)] = made.as_slice() else {
            panic!("one dismissal, not {made:?}");
        };
        assert_eq!(
            reason,
            "The layout as it stands:\n- Why not? (/input/why): null\n\
             The reader's words:\nMind the gull's nest."
        );
    }

    /// Whether the window offers an answer of its own under the surface.
    fn offers_a_response(rows: &[String]) -> bool {
        rows.iter()
            .any(|row| row.contains("Response:") || row.contains("[ Respond ]"))
    }

    /// Whether the foot says the bead's surface is what answers it.
    fn says_its_buttons_answer(shown: &Shown) -> bool {
        matches!(
            &shown.said,
            Some(Said::NotWritten { write: Write::Respond, why, .. })
                if why == phrase::ANSWERED_BY_ITS_BUTTONS
        )
    }

    /// A surface with a Button that answers is the only way to answer its
    /// bead from the window, even while the Button's checks hold it back:
    /// nothing is drawn under it, and `R` opens no entry and says why. The
    /// bead can still be dismissed.
    #[test]
    fn a_surface_with_a_button_that_answers_is_the_only_way_to_answer() {
        for name in ["inputs", "checks", "own-words"] {
            let (mut shown, writing, _) = pressing(name, AWAITING_A_HUMAN);
            let rows = bead_view(&mut shown, 120, 60);
            assert!(!offers_a_response(&rows), "{name}: {rows:#?}");

            assert!(shown.apply(Action::Write(Write::Respond)));
            assert!(shown.entry.is_none(), "{name} opens no entry");
            assert!(says_its_buttons_answer(&shown), "{name}: {:?}", shown.said);
            assert!(writing.made().is_empty(), "{name}: {:?}", writing.made());

            assert!(shown.apply(Action::Write(Write::Dismiss)));
            assert_eq!(writing.made().len(), 1, "{name} is dismissed");
        }
    }

    /// A collection can bring a bead a surface with a Button that answers
    /// while the reader is answering it in their own words. Neither the
    /// entry nor the Send on the last frame then answers it, and a press on
    /// the Button sends none of the words.
    #[test]
    fn a_surface_brought_with_a_button_that_answers_takes_the_response_away() {
        let answering = || storing(fixture("inputs").stored);
        let typed = || {
            let (mut shown, writing, _) = pressing("inputs", AWAITING_A_HUMAN);
            shown.collected(storing(a_surface_counting_wicks()));
            bead_view(&mut shown, 120, 40);
            words_typed(&mut shown, "Not before April.");
            (shown, writing)
        };

        let (mut shown, writing) = typed();
        assert!(shown.apply(Action::Write(Write::Respond)));
        shown.collected(answering());
        assert!(shown.typing(Typing::Sought));
        assert!(says_its_buttons_answer(&shown), "{:?}", shown.said);
        assert!(writing.made().is_empty(), "{:?}", writing.made());

        for control in [show::Control::Words, show::Control::Send] {
            let (mut shown, writing) = typed();
            control_ringed(&mut shown, &control);
            shown.collected(answering());
            assert!(shown.press());
            assert!(shown.entry.is_none(), "{control:?} opens no entry");
            assert!(says_its_buttons_answer(&shown), "{:?}", shown.said);
            assert!(writing.made().is_empty(), "{:?}", writing.made());

            assert!(!offers_a_response(&bead_view(&mut shown, 120, 40)));
            ring_on(&mut shown, &on("book", BOOK));
            assert!(shown.press());
            let given = the_response(&writing);
            assert!(!given.contains("Not before April."), "{given}");
        }
    }

    /// A Send made with the window's keys answers with the words typed, then
    /// every input as the surface stores it: on a surface with Buttons that
    /// only dismiss and on one with none.
    #[test]
    fn a_send_answers_with_the_words_and_every_input_and_no_button() {
        for name in ["dismiss", "send-without-button"] {
            let (mut shown, writing, _) = pressing(name, AWAITING_A_HUMAN);
            let drawn = fixture(name);
            let inputs = read_surface(&drawn.stored, drawn.bead())
                .expect("a fixture is drawn")
                .inputs();
            assert!(!inputs.is_empty(), "{name} has inputs");
            words_typed(&mut shown, "Neither will do.");
            control_ringed(&mut shown, &show::Control::Send);
            assert!(shown.press());

            assert_eq!(
                the_response(&writing),
                format!(
                    "Neither will do.\nThe layout as it stands:\n{}",
                    inputs.join("\n")
                ),
                "{name}"
            );
        }
    }

    /// `R` takes up the words already typed under the surface, and `Enter`
    /// sends them with every input.
    #[test]
    fn the_response_key_sends_the_words_kept_and_every_input() {
        let (mut shown, writing, _) = pressing("send-without-button", AWAITING_A_HUMAN);
        words_typed(&mut shown, "Ask the harbour");
        assert!(shown.apply(Action::Write(Write::Respond)));
        for glyph in " master.".chars() {
            shown.typing(Typing::Edit(Edit::Character(glyph)));
        }
        assert!(shown.typing(Typing::Sought));

        let given = the_response(&writing);
        assert!(
            given.starts_with("Ask the harbour master.\nThe layout as it stands:\n- "),
            "{given}"
        );
    }

    /// A Send with no words sends the inputs alone, and one on a surface
    /// with no inputs either sends nothing and says so.
    #[test]
    fn a_send_with_no_words_sends_the_inputs_or_says_nothing_was_typed() {
        let (mut shown, writing, _) = pressing("send-without-button", AWAITING_A_HUMAN);
        control_ringed(&mut shown, &show::Control::Send);
        assert!(shown.press());
        assert!(the_response(&writing).starts_with("The layout as it stands:\n- "));

        let (mut shown, writing, _) = pressing("send-words-alone", AWAITING_A_HUMAN);
        control_ringed(&mut shown, &show::Control::Send);
        assert!(shown.press());
        assert!(writing.made().is_empty(), "{:?}", writing.made());
        assert!(
            matches!(&shown.said, Some(Said::NotWritten { why, .. }) if why == phrase::NOTHING_TYPED),
            "{:?}",
            shown.said
        );
    }

    /// A surface the window is too narrow to draw gives a response none of
    /// its inputs, since the reader cannot see them, and one it draws gives
    /// them all.
    #[test]
    fn a_response_gives_the_inputs_only_where_the_window_draws_them() {
        const CARDS: usize = 16;
        let mut components = vec![
            serde_json::json!({"id": "root", "component": "Column", "children": ["card_0", "moor"]}),
            serde_json::json!({"id": "moor", "component": "CheckBox", "label": "Moor", "value": {"@path": "/moor"}}),
            serde_json::json!({"id": format!("card_{CARDS}"), "component": "Text", "text": {"@path": "/tide"}}),
        ];
        components.extend((0..CARDS).map(|card| {
            serde_json::json!({"id": format!("card_{card}"), "component": "Card",
                "child": format!("card_{}", card + 1)})
        }));
        let (mut shown, writing, _) = pressing("inputs", AWAITING_A_HUMAN);
        shown.collected(storing(a_surface_for(
            "inputs",
            components.into(),
            serde_json::json!({"tide": "x".repeat(100_000), "moor": true}),
        )));
        for (width, drawn) in [(40, false), (200, true)] {
            let page = bead_view(&mut shown, width, 40);
            assert_eq!(
                !page.iter().any(|row| row.contains("the A2UI surface is")),
                drawn,
                "{width} columns: {page:?}"
            );
            assert!(shown.apply(Action::Write(Write::Respond)));
            typed_over(&mut shown, "Aye.");
            let made = writing.made();
            let (_, _, _, given) = made.last().expect("a response");
            assert_eq!(
                given.contains("- Moor (/moor): true"),
                drawn,
                "{width} columns: {given}"
            );
            shown.wrote(&Wrote {
                bead: shown.selected_bead().cloned().expect("a bead"),
                write: Write::Respond,
                refused: Some("the tracker is read-only".to_string()),
                at: an_instant(),
            });
        }
    }

    /// Inputs too long to send leave a Send and a Button to answer all the
    /// same, with one line in place of every input.
    #[test]
    fn inputs_too_long_to_send_still_leave_the_bead_answered() {
        let send = fixture("send-values-too-long").expect["sends"][0].clone();
        let words = "Not while the glass is falling.";
        assert_eq!(send["words"], words);
        let (mut shown, writing, _) = pressing("send-values-too-long", AWAITING_A_HUMAN);
        words_typed(&mut shown, words);
        control_ringed(&mut shown, &show::Control::Send);
        assert!(shown.press());
        assert_eq!(the_response(&writing), send["respond"]);

        let press = fixture("values-too-long").expect["presses"][0].clone();
        let (mut shown, writing, _) = pressing("values-too-long", AWAITING_A_HUMAN);
        ring_on(&mut shown, &on("sail", &[1]));
        assert!(shown.press());
        assert_eq!(
            untimed(&the_response(&writing)),
            untimed(press["respond"].as_str().expect("the press responds"))
        );
    }

    /// Words typed stay in the field where bd refuses the response, and are
    /// gone once it takes one. A bead that takes no answer draws no field.
    #[test]
    fn words_stay_until_bd_takes_the_response() {
        let (mut shown, _, _) = pressing("send-without-button", AWAITING_A_HUMAN);
        let bead = shown.selected_bead().cloned().expect("a bead");
        words_typed(&mut shown, "Not before April.");
        control_ringed(&mut shown, &show::Control::Send);
        assert!(shown.press());
        assert!(
            !bead_view(&mut shown, 120, 40)
                .iter()
                .any(|row| row.contains("[ Respond ]")),
            "a response under way leaves nothing to send"
        );

        let answered = |refused: Option<&str>| Wrote {
            bead: bead.clone(),
            write: Write::Respond,
            refused: refused.map(str::to_string),
            at: an_instant(),
        };
        shown.wrote(&answered(Some("the tracker is read-only")));
        drawn_on(
            &bead_view(&mut shown, 120, 40),
            "Response: Not before April.",
        );

        shown.wrote(&answered(None));
        assert_eq!(shown.show.words(&bead), "");
    }

    /// A surface that replaces the one drawn, with no Button that answers
    /// either, leaves the words typed under it where they were.
    #[test]
    fn words_stay_when_the_surface_is_replaced() {
        let (mut shown, writing, _) = pressing("inputs", AWAITING_A_HUMAN);
        shown.collected(storing(a_surface_for(
            "inputs",
            serde_json::json!([{"id": "root", "component": "Text", "text": "How many wicks?"}]),
            serde_json::json!({}),
        )));
        bead_view(&mut shown, 120, 40);
        words_typed(&mut shown, "Not before April.");
        shown.collected(storing(a_surface_counting_wicks()));
        drawn_on(
            &bead_view(&mut shown, 120, 40),
            "Response: Not before April.",
        );
        control_ringed(&mut shown, &show::Control::Send);
        assert!(shown.press());
        assert_eq!(
            the_response(&writing),
            "Not before April.\nThe layout as it stands:\n- Wicks (/wicks): 3\n- Note (/note): \"\""
        );
    }

    /// `Tab` reaches the `slider` fixture's Slider, and `Enter` opens the
    /// entry for its number. What is typed moves the knob to the nearest
    /// step, and the Button then sends what the fixture says.
    #[test]
    fn a_slider_is_set_with_the_windows_keys_and_its_button_sends_its_value() {
        let presses = fixture("slider").expect["presses"]
            .as_array()
            .cloned()
            .expect("the fixture names presses");
        let (mut shown, writing, _) = pressing("slider", AWAITING_A_HUMAN);
        ring_on(&mut shown, &on("depth", &[0]));
        assert!(shown.press());
        let entry = shown.entry.as_ref().expect("the entry is up");
        assert_eq!(entry.asks(), "Dredge to depth (1 to 4): ");
        assert_eq!(entry.query.typed(), "2.5");
        typed_over(&mut shown, "3.1");

        let rows = bead_view(&mut shown, 120, 40);
        drawn_on(&rows, "Dredge to depth: 3");
        drawn_on(&rows, "━━━━━━━━━━━━━●───────");
        ring_on(&mut shown, &on("dredge", &[1]));
        assert!(shown.press());

        let made = writing.made();
        let [(_, _, Write::Respond, given)] = made.as_slice() else {
            panic!("one response, not {made:?}");
        };
        let wanted = presses[1]["respond"].as_str().expect("the press responds");
        assert_eq!(untimed(given), untimed(wanted));
    }

    /// `Tab` reaches each title of the `tabs` fixture's Tabs, on a bead that
    /// takes no answer too, and `Enter` shows its tab.
    #[test]
    fn a_tab_is_chosen_with_the_windows_keys_on_any_bead() {
        let (mut shown, ..) = pressing("tabs", &[]);
        let second = Pressable {
            choice: Some(1),
            ..on("tenders", &[1])
        };
        ring_on(&mut shown, &second);
        assert!(shown.press());

        let rows = bead_view(&mut shown, 120, 40);
        drawn_on(&rows, "£4,200.00 and three days on site.");
        assert!(
            !rows.iter().any(|row| row.contains("£3,850.50")),
            "the first tab is still drawn: {rows:#?}"
        );
        assert_eq!(shown.show.on_pressable(), Some(&second));
    }

    /// `Tab` reaches the `modal` fixture's trigger and `Enter` opens the
    /// Modal. `Tab` then reaches the Button inside it, which answers the
    /// bead, and `Esc` closes the Modal and puts the ring back on its
    /// trigger before it leaves the window.
    #[test]
    fn a_modal_is_opened_pressed_inside_and_closed_with_the_windows_keys() {
        let (mut shown, writing, _) = pressing("modal", AWAITING_A_HUMAN);
        shown.collected(storing_for("modal", modal_holding_a_button()));
        bead_view(&mut shown, 120, 40);
        let modal = on("soundings", &[1]);
        ring_on(&mut shown, &modal);
        assert!(shown.press());
        drawn_on(
            &bead_view(&mut shown, 120, 40),
            "1.8 m below chart datum at low water.",
        );

        ring_on(&mut shown, &on("soundings_when", &[1, 1, 1]));
        assert!(shown.press());
        let made = writing.made();
        let [(_, _, Write::Respond, given)] = made.as_slice() else {
            panic!("one response, not {made:?}");
        };
        assert!(given.starts_with("noted\n"), "{given:?}");

        assert!(shown.close_a_modal());
        let rows = bead_view(&mut shown, 120, 40);
        assert!(
            !rows.iter().any(|row| row.contains("1.8 m below")),
            "the Modal is still open: {rows:#?}"
        );
        assert_eq!(shown.show.on_pressable(), Some(&modal));
        assert!(!shown.close_a_modal(), "no Modal is left open");
    }

    /// `Tab` stands on the text of a Modal's trigger beside a Button, and
    /// `Enter` there opens the Modal and sends nothing.
    #[test]
    fn a_modals_trigger_beside_a_button_opens_it_with_the_windows_keys() {
        let (mut shown, writing, _) = pressing("modal", AWAITING_A_HUMAN);
        shown.collected(storing_for("modal", modal_triggered_beside_a_button()));
        bead_view(&mut shown, 120, 40);
        ring_on(&mut shown, &on("soundings", &[1]));
        assert!(shown.press());
        drawn_on(
            &bead_view(&mut shown, 120, 40),
            "1.8 m below chart datum at low water.",
        );
        assert!(writing.made().is_empty(), "{:?}", writing.made());
    }

    /// Text that is no number changes a Slider not at all, and the foot asks
    /// for a number.
    #[test]
    fn a_slider_takes_no_text_that_is_not_a_number() {
        let (mut shown, ..) = pressing("slider", AWAITING_A_HUMAN);
        ring_on(&mut shown, &on("depth", &[0]));
        assert!(shown.press());
        typed_over(&mut shown, "deep");

        assert_eq!(
            shown.said,
            Some(Said::NotEntered("write it as a number".to_string()))
        );
        drawn_on(&bead_view(&mut shown, 120, 40), "Dredge to depth: 2.5");
    }

    /// An edit shows in the window at once, and the ring stays where it was.
    #[test]
    fn an_edit_shows_in_the_window_and_the_ring_stays_on_the_input() {
        let (mut shown, ..) = pressing("inputs", AWAITING_A_HUMAN);
        ring_on(&mut shown, &on("tow", TOW));
        assert!(shown.press());
        ring_on(&mut shown, &a_choice_of("crew", CREW, 1));
        assert!(shown.press());

        let rows = bead_view(&mut shown, 120, 40);
        drawn_on(&rows, "☑ Tow the barge in");
        drawn_on(&rows, "○ Day crew");
        drawn_on(&rows, "◉ Night crew");
        assert_eq!(
            shown.show.on_pressable(),
            Some(&a_choice_of("crew", CREW, 1))
        );
    }

    /// `Enter` on a field opens the entry holding the value the field holds,
    /// asked for by the field's label, and `Esc` leaves the value as it was.
    #[test]
    fn esc_in_a_fields_entry_leaves_its_value_as_it_was() {
        let (mut shown, ..) = pressing("inputs", AWAITING_A_HUMAN);
        ring_on(&mut shown, &on("start", START));
        assert!(shown.press());

        let entry = shown.entry.as_ref().expect("the entry is up");
        assert_eq!(entry.asks(), "Start (YYYY-MM-DD HH:MM): ");
        assert_eq!(entry.query.typed(), "2027-03-15 06:30");

        shown.typing(Typing::Edit(Edit::RubOutToStart));
        shown.typing(Typing::Edit(Edit::Character('x')));
        assert!(shown.typing(Typing::Abandoned));
        let rows = bead_view(&mut shown, 120, 40);
        drawn_on(&rows, "Start: 2027-03-15 06:30");
    }

    /// A date that does not read changes nothing, and the foot says the form
    /// it is written in.
    #[test]
    fn a_date_that_does_not_read_is_not_entered_and_the_foot_says_why() {
        let (mut shown, ..) = pressing("inputs", AWAITING_A_HUMAN);
        ring_on(&mut shown, &on("start", START));
        assert!(shown.press());

        typed_over(&mut shown, "16/03/2027 05:45");

        assert_eq!(
            shown.said,
            Some(Said::NotEntered("write it as YYYY-MM-DD HH:MM".to_string()))
        );
        let rows = bead_view(&mut shown, 120, 40);
        drawn_on(&rows, "Start: 2027-03-15 06:30");
    }

    /// What the reader entered outlasts a collection that leaves the bead's
    /// surface as it was, and one that writes the surface afresh where it
    /// still binds the same place.
    #[test]
    fn an_edit_outlasts_a_surface_written_afresh_that_still_asks_for_it() {
        let (mut shown, ..) = pressing("inputs", AWAITING_A_HUMAN);
        ring_on(&mut shown, &on("tow", TOW));
        assert!(shown.press());

        shown.collected(labelled_grove("inputs", AWAITING_A_HUMAN));
        drawn_on(&bead_view(&mut shown, 120, 40), "☑ Tow the barge in");

        let rewritten = fixture("inputs")
            .stored
            .replace("Tow the barge in", "Tow the lighter in");
        shown.collected(storing(rewritten));

        drawn_on(&bead_view(&mut shown, 120, 40), "☑ Tow the lighter in");
    }

    /// A surface for the bead the fixture `name` names, of `components` over
    /// `model`, as its surface key stores it.
    fn a_surface_for(
        name: &str,
        components: serde_json::Value,
        model: serde_json::Value,
    ) -> String {
        serde_json::json!({"version": "1.0", "createSurface": {
            "surfaceId": fixture(name).bead(),
            "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components": components,
            "dataModel": model
        }})
        .to_string()
    }

    /// The bead window over the `inputs` fixture's bead, which awaits a
    /// human, storing `stored` in place of the fixture's surface.
    fn pressing_on(stored: String) -> Shown {
        let (mut shown, ..) = pressing("inputs", AWAITING_A_HUMAN);
        shown.collected(storing(stored));
        bead_view(&mut shown, 120, 40);
        shown
    }

    /// A surface asking how many wicks, which a Text counts, and for a note.
    fn a_surface_counting_wicks() -> String {
        a_surface_for(
            "inputs",
            serde_json::json!([
                {"id": "root", "component": "Column", "children": ["wicks", "counted", "note"]},
                {"id": "wicks", "component": "TextField", "label": "Wicks", "variant": "number",
                 "value": {"@path": "/wicks"}},
                {"id": "counted", "component": "Text",
                 "text": {"@call": "formatNumber", "args": {"value": {"@path": "/wicks"}}}},
                {"id": "note", "component": "TextField", "label": "Note", "value": {"@path": "/note"}}
            ]),
            serde_json::json!({"wicks": 3, "note": ""}),
        )
    }

    /// Whether the window says the surface changed and dropped something
    /// the reader gave.
    fn says_it_dropped(rows: &[String]) -> bool {
        let (gone, _) = phrase::surface_changed_dropping_words()
            .split_once(':')
            .expect("the line says what is gone, then why");
        rows.iter().any(|row| row.contains(gone))
    }

    /// A surface changing under the reader keeps the words they gave where
    /// it still asks for them, says it dropped the rest, and keeps the ring
    /// on the field it was on. A field binding the same place under another
    /// id, relative to the root, still takes the words, and the ring the
    /// gone field held is on nothing.
    #[test]
    fn a_surface_changing_under_the_reader_keeps_their_ring_and_their_words() {
        let mut shown = pressing_on(a_surface_counting_wicks());
        ring_on(&mut shown, &on("wicks", &[0]));
        assert!(shown.press());
        typed_over(&mut shown, "5");
        ring_on(&mut shown, &on("note", &[2]));
        assert!(shown.press());
        typed_over(&mut shown, "Trim them");

        shown.collected(storing(a_surface_for(
            "inputs",
            serde_json::json!([
                {"id": "root", "component": "Column", "children": ["note", "even"]},
                {"id": "note", "component": "TextField", "label": "Note", "value": {"@path": "/note"}},
                {"id": "even", "component": "Text", "text": "Trim them to an even length"}
            ]),
            serde_json::json!({"note": ""}),
        )));
        let rows = bead_view(&mut shown, 120, 40);
        drawn_on(&rows, "Note: Trim them");
        assert!(says_it_dropped(&rows), "{rows:#?}");
        assert_eq!(shown.show.on_pressable(), Some(&on("note", &[0])));

        shown.collected(storing(a_surface_for(
            "inputs",
            serde_json::json!([
                {"id": "root", "component": "Column", "children": ["remark"]},
                {"id": "remark", "component": "TextField", "label": "Remark", "value": {"@path": "note"}}
            ]),
            serde_json::json!({"note": ""}),
        )));
        drawn_on(&bead_view(&mut shown, 120, 40), "Remark: Trim them");
        assert_eq!(shown.show.on_pressable(), None);
    }

    /// The window stops saying it dropped something once the reader gives
    /// a value again.
    #[test]
    fn the_window_says_what_it_dropped_until_the_reader_gives_again() {
        let mut shown = pressing_on(a_surface_counting_wicks());
        ring_on(&mut shown, &on("wicks", &[0]));
        assert!(shown.press());
        typed_over(&mut shown, "5");

        shown.collected(storing(a_surface_for(
            "inputs",
            serde_json::json!([
                {"id": "root", "component": "Column", "children": ["note"]},
                {"id": "note", "component": "TextField", "label": "Note", "value": {"@path": "/note"}}
            ]),
            serde_json::json!({"note": ""}),
        )));
        assert!(says_it_dropped(&bead_view(&mut shown, 120, 40)));

        ring_on(&mut shown, &on("note", &[0]));
        assert!(shown.press());
        typed_over(&mut shown, "Trim");
        let rows = bead_view(&mut shown, 120, 40);
        drawn_on(&rows, "Note: Trim");
        assert!(!says_it_dropped(&rows), "{rows:#?}");
    }

    /// A value typed in a List's row carries into a changed surface that
    /// draws the same row, and the ring stays on it. A surface whose root no
    /// longer reaches the List draws no row, beside a stray field binding
    /// the row's place, and the window says the value was dropped.
    #[test]
    fn a_value_typed_in_a_list_row_carries_only_into_a_row_the_changed_surface_draws() {
        a_value_typed_in_the_second_row_carries_only_into_a_drawn_row(
            serde_json::json!({"@path": "length"}),
            serde_json::json!([{"length": ""}, {"length": ""}]),
            "/wicks/1/length",
        );
    }

    /// A row's field bound to `.` writes the row itself, and carries under
    /// the row's own place as a field of the row does.
    #[test]
    fn a_value_typed_in_a_list_row_bound_to_the_row_itself_carries_into_the_changed_surface() {
        a_value_typed_in_the_second_row_carries_only_into_a_drawn_row(
            serde_json::json!({"@path": "."}),
            serde_json::json!(["", ""]),
            "/wicks/1",
        );
    }

    /// Draws a List whose rows each hold a field bound by `bound` over
    /// `wicks`, types in the second row's field, and changes the surface
    /// twice: once drawing the same rows, and once reaching no row from its
    /// root, beside a stray field bound to `stray`.
    fn a_value_typed_in_the_second_row_carries_only_into_a_drawn_row(
        bound: serde_json::Value,
        wicks: serde_json::Value,
        stray: &str,
    ) {
        let measuring = |said: &str, reached: serde_json::Value| {
            a_surface_for(
                "inputs",
                serde_json::json!([
                    {"id": "root", "component": "Column", "children": reached},
                    {"id": "said", "component": "Text", "text": said},
                    {"id": "wicks", "component": "List",
                     "children": {"componentId": "wick", "path": "/wicks"}},
                    {"id": "wick", "component": "TextField", "label": "Length", "value": bound},
                    {"id": "stray", "component": "TextField", "label": "Stray",
                     "value": {"@path": stray}}
                ]),
                serde_json::json!({ "wicks": wicks }),
            )
        };
        let second_wick = on("wick", &[1, 1]);
        let mut shown = pressing_on(measuring(
            "Measure each wick",
            serde_json::json!(["said", "wicks"]),
        ));
        ring_on(&mut shown, &second_wick);
        assert!(shown.press());
        typed_over(&mut shown, "Long");

        shown.collected(storing(measuring(
            "Measure each wick again",
            serde_json::json!(["said", "wicks"]),
        )));
        let rows = bead_view(&mut shown, 120, 40);
        drawn_on(&rows, "Length: Long");
        assert!(!says_it_dropped(&rows), "{rows:#?}");
        assert_eq!(shown.show.on_pressable(), Some(&second_wick));

        shown.collected(storing(measuring(
            "Say nothing of wicks",
            serde_json::json!(["said"]),
        )));
        let rows = bead_view(&mut shown, 120, 40);
        drawn_on(&rows, "Say nothing of wicks");
        assert!(rows.iter().all(|row| !row.contains("Long")), "{rows:#?}");
        assert!(says_it_dropped(&rows), "{rows:#?}");
    }

    /// The ring on one option of a ChoicePicker goes back to that option in
    /// a changed surface that still draws the picker, wherever the option
    /// now sits, so that the reader's next press chooses what they were on.
    #[test]
    fn the_option_the_ring_was_on_keeps_it_when_the_surface_changes() {
        let choosing = |said: &str, oils: &[&str]| {
            let options: Vec<_> = oils
                .iter()
                .map(|oil| serde_json::json!({"label": oil, "value": oil}))
                .collect();
            a_surface_for(
                "inputs",
                serde_json::json!([
                    {"id": "root", "component": "Column", "children": ["said", "oils"]},
                    {"id": "said", "component": "Text", "text": said},
                    {"id": "oils", "component": "ChoicePicker", "label": "Oils",
                     "variant": "multipleSelection", "options": options,
                     "value": {"@path": "/oils"}}
                ]),
                serde_json::json!({"oils": []}),
            )
        };
        let mut shown = pressing_on(choosing("Choose the oils", &["whale", "colza", "olive"]));
        ring_on(&mut shown, &a_choice_of("oils", &[1], 1));

        shown.collected(storing(choosing(
            "Choose the oils again",
            &["olive", "whale", "colza"],
        )));

        drawn_on(&bead_view(&mut shown, 120, 40), "Choose the oils again");
        assert_eq!(
            shown.show.on_pressable(),
            Some(&a_choice_of("oils", &[1], 2))
        );
    }

    /// A value given under a place the changed surface no longer binds has
    /// no place in it, and the window says so. The ring stays on the field,
    /// which is the same control of the same component.
    #[test]
    fn a_value_carries_only_into_the_place_a_changed_surface_binds() {
        a_value_typed_in_a_field_meets_its_component_changed(
            serde_json::json!([
                {"id": "wick", "component": "TextField", "label": "Length",
                 "value": {"@path": "/new"}}
            ]),
            (None, true, Some(on("wick", &[1]))),
        );
    }

    /// A path names a place in the data model however it is spelt, so a
    /// value carries into a changed surface that spells the same place
    /// another way.
    #[test]
    fn a_value_carries_into_the_same_place_however_the_changed_surface_spells_its_path() {
        a_value_typed_in_a_field_meets_its_component_changed(
            serde_json::json!([
                {"id": "wick", "component": "TextField", "label": "Length",
                 "value": {"@path": "/old/"}}
            ]),
            (Some("Length: Long"), false, Some(on("wick", &[1]))),
        );
    }

    /// A component drawn again as another kind of control takes the ring
    /// off it, so that the reader's next `Enter` presses nothing they did
    /// not mean to.
    #[test]
    fn the_ring_goes_where_its_component_becomes_another_kind_of_control() {
        a_value_typed_in_a_field_meets_its_component_changed(
            serde_json::json!([
                {"id": "wick", "component": "Button", "child": "wick_label",
                 "action": {"event": {"name": "trim"}}},
                {"id": "wick_label", "component": "Text", "text": "Trim it"}
            ]),
            (None, true, None),
        );
    }

    /// Draws a surface asking for a wick's length in a field bound to
    /// `/old`, types in it, and changes the surface to draw `wick` in its
    /// place, then checks the window against `expected`: the row the value
    /// is drawn on where it is drawn at all, whether the window says it
    /// dropped something, and where the ring is.
    fn a_value_typed_in_a_field_meets_its_component_changed(
        wick: serde_json::Value,
        expected: (Option<&str>, bool, Option<Pressable>),
    ) {
        let asking = |said: &str, wick: serde_json::Value| {
            let mut components = vec![
                serde_json::json!({"id": "root", "component": "Column", "children": ["said", "wick"]}),
                serde_json::json!({"id": "said", "component": "Text", "text": said}),
            ];
            components.extend(wick.as_array().expect("a list").iter().cloned());
            a_surface_for("inputs", components.into(), serde_json::json!({}))
        };
        let mut shown = pressing_on(asking(
            "Measure the wick",
            serde_json::json!([
                {"id": "wick", "component": "TextField", "label": "Length",
                 "value": {"@path": "/old"}}
            ]),
        ));
        ring_on(&mut shown, &on("wick", &[1]));
        assert!(shown.press());
        typed_over(&mut shown, "Long");

        shown.collected(storing(asking("Measure the wick anew", wick)));

        let rows = bead_view(&mut shown, 120, 40);
        drawn_on(&rows, "Measure the wick anew");
        let (value, dropped, ring) = expected;
        match value {
            Some(value) => {
                drawn_on(&rows, value);
            }
            None => assert!(rows.iter().all(|row| !row.contains("Long")), "{rows:#?}"),
        }
        assert_eq!(says_it_dropped(&rows), dropped, "{rows:#?}");
        assert_eq!(shown.show.on_pressable(), ring.as_ref());
    }

    /// A changed surface the window cannot draw takes nothing the reader
    /// gave, and the window says so over the description.
    #[test]
    fn a_changed_surface_the_window_cannot_draw_says_it_dropped_what_was_given() {
        let mut shown = pressing_on(a_surface_counting_wicks());
        ring_on(&mut shown, &on("note", &[2]));
        assert!(shown.press());
        typed_over(&mut shown, "Trim them");

        shown.collected(storing("not a surface".to_string()));

        let rows = bead_view(&mut shown, 120, 40);
        assert!(says_it_dropped(&rows), "{rows:#?}");
        assert_eq!(shown.show.on_pressable(), None);
    }

    /// A surface holding a Modal whose content holds two Buttons, with a
    /// Button after it, for the `modal` fixture's bead.
    fn a_modal_between_buttons() -> String {
        a_surface_for(
            "modal",
            serde_json::json!([
                {"id": "root", "component": "Column", "children": ["heading", "soundings", "after"]},
                {"id": "heading", "component": "Text", "text": "The survey found silt."},
                {"id": "soundings", "component": "Modal", "trigger": "soundings_link",
                 "content": "soundings_detail"},
                {"id": "soundings_link", "component": "Text", "text": "See the soundings"},
                {"id": "soundings_detail", "component": "Column", "children": ["noted", "doubted"]},
                {"id": "noted", "component": "Button", "child": "noted_label",
                 "action": {"event": {"name": "noted"}}},
                {"id": "noted_label", "component": "Text", "text": "Noted"},
                {"id": "doubted", "component": "Button", "child": "doubted_label",
                 "action": {"event": {"name": "doubted"}}},
                {"id": "doubted_label", "component": "Text", "text": "Doubted"},
                {"id": "after", "component": "Button", "child": "after_label",
                 "action": {"event": {"name": "after"}}},
                {"id": "after_label", "component": "Text", "text": "Sound again"}
            ]),
            serde_json::json!({}),
        )
    }

    /// While a Modal is open, `Tab` steps only through what its content
    /// draws, coming round to the first past the last, and never reaches
    /// what lies behind it. Once it is closed, `Tab` reaches the rest again.
    #[test]
    fn tab_stays_inside_an_open_modal() {
        let (mut shown, ..) = pressing("modal", AWAITING_A_HUMAN);
        shown.collected(storing_for("modal", a_modal_between_buttons()));
        bead_view(&mut shown, 120, 40);
        ring_on(&mut shown, &on("soundings", &[1]));
        assert!(shown.press());
        bead_view(&mut shown, 120, 40);

        let mut stops = Vec::new();
        for _ in 0..3 {
            assert!(shown.apply(Action::NextRelated));
            bead_view(&mut shown, 120, 40);
            stops.push(shown.show.on_pressable().cloned());
        }
        assert_eq!(
            stops,
            [
                Some(on("noted", &[1, 1, 0])),
                Some(on("doubted", &[1, 1, 1])),
                Some(on("noted", &[1, 1, 0])),
            ]
        );

        assert!(shown.close_a_modal());
        bead_view(&mut shown, 120, 40);
        ring_on(&mut shown, &on("after", &[2]));
    }

    /// While a Modal is open, `Shift+Tab` steps back through what its content
    /// draws, so the first step back from outside it lands on its last.
    #[test]
    fn shift_tab_stays_inside_an_open_modal() {
        let (mut shown, ..) = pressing("modal", AWAITING_A_HUMAN);
        shown.collected(storing_for("modal", a_modal_between_buttons()));
        bead_view(&mut shown, 120, 40);
        ring_on(&mut shown, &on("soundings", &[1]));
        assert!(shown.press());
        bead_view(&mut shown, 120, 40);

        let mut stops = Vec::new();
        for _ in 0..3 {
            assert!(shown.apply(Action::PreviousRelated));
            bead_view(&mut shown, 120, 40);
            stops.push(shown.show.on_pressable().cloned());
        }
        assert_eq!(
            stops,
            [
                Some(on("doubted", &[1, 1, 1])),
                Some(on("noted", &[1, 1, 0])),
                Some(on("doubted", &[1, 1, 1])),
            ]
        );
    }

    /// The window holds a Modal while one is open on the bead's surface,
    /// which is what turns its write keys off, and lets it go once the
    /// Modal is closed.
    #[test]
    fn the_window_holds_a_modal_while_one_is_open() {
        let (mut shown, ..) = pressing("modal", AWAITING_A_HUMAN);
        shown.collected(storing_for("modal", a_modal_between_buttons()));
        bead_view(&mut shown, 120, 40);
        assert!(!shown.holds_a_modal());

        ring_on(&mut shown, &on("soundings", &[1]));
        assert!(shown.press());
        assert!(shown.holds_a_modal());

        assert!(shown.close_a_modal());
        assert!(!shown.holds_a_modal());
    }

    /// Type `typed` into the entry over whatever it held, leaving it open.
    fn typing_into_the_entry(shown: &mut Shown, typed: &str) {
        assert!(shown.entry.is_some(), "the entry is up");
        shown.typing(Typing::Edit(Edit::RubOutToStart));
        for glyph in typed.chars() {
            shown.typing(Typing::Edit(Edit::Character(glyph)));
        }
    }

    /// An entry open when a collection changes the bead's surface stays
    /// open with the words typed into it, on the input that writes the same
    /// place in the new surface, and asks for it as that input asks. Enter
    /// then gives the words to that input.
    #[test]
    fn an_entry_open_when_the_surface_changes_stays_open_on_the_input_writing_its_place() {
        let mut shown = pressing_on(a_surface_counting_wicks());
        ring_on(&mut shown, &on("note", &[2]));
        assert!(shown.press());
        typing_into_the_entry(&mut shown, "Trim them");

        shown.collected(storing(a_surface_for(
            "inputs",
            serde_json::json!([
                {"id": "root", "component": "Column", "children": ["said", "remark"]},
                {"id": "said", "component": "Text", "text": "Say how to trim them"},
                {"id": "remark", "component": "TextField", "label": "Remark", "value": {"@path": "note"}}
            ]),
            serde_json::json!({"note": ""}),
        )));

        let entry = shown.entry.as_ref().expect("the entry is still up");
        assert_eq!(entry.asks(), "Remark: ");
        assert_eq!(entry.query.typed(), "Trim them");
        assert!(shown.typing(Typing::Sought));
        let rows = bead_view(&mut shown, 120, 40);
        drawn_on(&rows, "Remark: Trim them");
        assert!(!says_it_dropped(&rows), "{rows:#?}");
        assert_eq!(shown.show.on_pressable(), Some(&on("remark", &[1])));
    }

    /// An entry carried into a changed surface goes to an input there that
    /// takes typing, past one writing the same place that takes none.
    #[test]
    fn an_entry_open_when_the_surface_changes_passes_over_an_input_that_takes_no_typing() {
        let mut shown = pressing_on(a_surface_counting_wicks());
        ring_on(&mut shown, &on("note", &[2]));
        assert!(shown.press());
        typing_into_the_entry(&mut shown, "Trim them");

        shown.collected(storing(a_surface_for(
            "inputs",
            serde_json::json!([
                {"id": "root", "component": "Column", "children": ["noted", "remark"]},
                {"id": "noted", "component": "CheckBox", "label": "Noted", "value": {"@path": "note"}},
                {"id": "remark", "component": "TextField", "label": "Remark", "value": {"@path": "note"}}
            ]),
            serde_json::json!({"note": ""}),
        )));

        let entry = shown.entry.as_ref().expect("the entry is still up");
        assert_eq!(entry.asks(), "Remark: ");
        assert_eq!(entry.query.typed(), "Trim them");
        assert_eq!(shown.show.on_pressable(), Some(&on("remark", &[1])));
    }

    /// A click outside an open Modal's content closes the Modal, as a click
    /// on the page's overlay does, and presses nothing behind it.
    #[test]
    fn a_click_outside_an_open_modal_closes_it_and_presses_nothing() {
        let (mut shown, writing, _) = pressing("modal", AWAITING_A_HUMAN);
        shown.collected(storing_for("modal", a_modal_between_buttons()));
        bead_view(&mut shown, 120, 40);
        ring_on(&mut shown, &on("soundings", &[1]));
        assert!(shown.press());
        let rows = bead_view(&mut shown, 120, 40);
        let row = drawn_on(&rows, "Sound again");
        let column = rows[usize::from(row)]
            .find("Sound again")
            .map(|at| rows[usize::from(row)][..at].chars().count())
            .expect("drawn");

        let landed = shown.clicked_bead(
            Rect::new(0, 0, 120, 40),
            u16::try_from(column).expect("narrow"),
            row,
        );

        assert_eq!(landed, Landed::Pressed);
        assert!(!shown.holds_a_modal());
        assert!(writing.made().is_empty(), "{:?}", writing.made());
        assert_ne!(shown.show.on_pressable(), Some(&on("after", &[2])));
    }

    /// A click inside an open Modal's content presses what it lands on.
    #[test]
    fn a_click_inside_an_open_modal_presses_what_it_lands_on() {
        let (mut shown, writing, _) = pressing("modal", AWAITING_A_HUMAN);
        shown.collected(storing_for("modal", a_modal_between_buttons()));
        bead_view(&mut shown, 120, 40);
        ring_on(&mut shown, &on("soundings", &[1]));
        assert!(shown.press());
        let rows = bead_view(&mut shown, 120, 40);
        let row = drawn_on(&rows, "Doubted");
        let column = rows[usize::from(row)]
            .find("Doubted")
            .map(|at| rows[usize::from(row)][..at].chars().count())
            .expect("drawn");

        let landed = shown.clicked_bead(
            Rect::new(0, 0, 120, 40),
            u16::try_from(column).expect("narrow"),
            row,
        );

        assert_eq!(landed, Landed::Pressed);
        assert_eq!(shown.show.on_pressable(), Some(&on("doubted", &[1, 1, 1])));
        assert_eq!(writing.made().len(), 1, "{:?}", writing.made());
    }

    /// An entry open when a collection writes the bead's surface afresh
    /// with no input writing the place it was typing a value for is taken
    /// away, and the window and the foot say so.
    #[test]
    fn an_entry_open_when_the_surface_changes_goes_where_nothing_writes_its_place() {
        let (mut shown, ..) = pressing("inputs", AWAITING_A_HUMAN);
        ring_on(&mut shown, &on("note", NOTE));
        assert!(shown.press());
        typing_into_the_entry(&mut shown, "Lighter at dawn");

        let rebound = fixture("inputs").stored.replace(
            r#""Notes for the skipper", "variant": "longText", "value": {"@path": "/input/note"}"#,
            r#""Notes for the crew", "variant": "longText", "value": {"@path": "/input/crew_note"}"#,
        );
        shown.collected(storing(rebound));

        assert!(shown.entry.is_none(), "the entry is still up");
        assert_eq!(
            shown.said,
            Some(Said::NotEntered(
                "the bead's surface changed while the entry was open".to_string()
            ))
        );
        let rows = bead_view(&mut shown, 120, 40);
        drawn_on(&rows, "Notes for the crew");
        assert!(says_it_dropped(&rows), "{rows:#?}");
        assert!(
            rows.iter().all(|row| !row.contains("Lighter at dawn")),
            "{rows:#?}"
        );
    }

    /// An entry open when a collection takes the bead's surface away is
    /// taken away with it, and the foot says why rather than dropping it
    /// unsaid.
    #[test]
    fn an_entry_open_when_the_surface_is_taken_away_goes_with_it() {
        let (mut shown, ..) = pressing("inputs", AWAITING_A_HUMAN);
        ring_on(&mut shown, &on("note", NOTE));
        assert!(shown.press());
        typing_into_the_entry(&mut shown, "Lighter at dawn");

        let mut bare = labelled_grove("inputs", AWAITING_A_HUMAN);
        for tree in &mut bare.collected {
            Arc::make_mut(tree).beads[0].metadata.remove(SURFACE_KEY);
        }
        bare.trees = bare.collected.clone();
        shown.collected(bare);

        assert!(shown.entry.is_none(), "the entry is still up");
        assert_eq!(
            shown.said,
            Some(Said::NotEntered(
                "the bead's surface changed while the entry was open".to_string()
            ))
        );
    }

    /// On a bead that takes no answer, the ring stops at no input, so no
    /// value can be edited there.
    #[test]
    fn on_a_bead_awaiting_no_human_the_ring_passes_every_input() {
        let (mut shown, ..) = pressing("inputs", &[]);

        assert!(!shown.apply(Action::NextRelated));
        assert!(!shown.press());
        assert!(shown.entry.is_none());
    }

    /// A click on a CheckBox ticks it, and one on an option of a
    /// ChoicePicker chooses it, as `Enter` on each does.
    #[test]
    fn a_click_on_a_checkbox_or_an_option_does_what_enter_does() {
        let (mut shown, ..) = pressing("inputs", AWAITING_A_HUMAN);
        let click_on = |shown: &mut Shown, drawn_as: &str| {
            let rows = bead_view(shown, 120, 40);
            let row = drawn_on(&rows, drawn_as);
            let column = rows[usize::from(row)]
                [..rows[usize::from(row)].find(drawn_as).expect("drawn")]
                .chars()
                .count();
            let column = u16::try_from(column).expect("a narrow row");
            shown.clicked_bead(Rect::new(0, 0, 120, 40), column, row)
        };

        assert_eq!(click_on(&mut shown, "☐ Tow the barge in"), Landed::Pressed);
        assert_eq!(click_on(&mut shown, "○ Night crew"), Landed::Pressed);

        let rows = bead_view(&mut shown, 120, 40);
        drawn_on(&rows, "☑ Tow the barge in");
        drawn_on(&rows, "◉ Night crew");
    }

    /// A click on a field opens the entry for its value, as `Enter` does.
    #[test]
    fn a_click_on_a_field_opens_its_entry() {
        let (mut shown, ..) = pressing("inputs", AWAITING_A_HUMAN);
        let rows = bead_view(&mut shown, 120, 40);
        let row = drawn_on(&rows, "Notes for the skipper");
        let column = rows[usize::from(row)]
            .find("Notes")
            .map(|at| rows[usize::from(row)][..at].chars().count())
            .expect("drawn");

        let landed = shown.clicked_bead(
            Rect::new(0, 0, 120, 40),
            u16::try_from(column).expect("narrow"),
            row,
        );

        assert_eq!(landed, Landed::Pressed);
        assert_eq!(
            shown.entry.as_ref().map(Entry::asks),
            Some("Notes for the skipper: ")
        );
    }

    /// The entry for an obscured field holds its value, to be drawn as dots.
    #[test]
    fn the_entry_for_an_obscured_field_draws_dots() {
        let components = serde_json::json!([
            {"id": "root", "component": "TextField", "label": "Pin", "variant": "obscured", "value": {"@path": "/pin"}}
        ]);
        let stored = serde_json::json!({"version": "1.0", "createSurface": {
            "surfaceId": "ark-7d6",
            "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components": components,
            "dataModel": {"pin": "4417"},
        }});
        let (mut shown, ..) = pressing("inputs", AWAITING_A_HUMAN);
        shown.collected(storing(stored.to_string()));
        bead_view(&mut shown, 120, 40);
        ring_on(&mut shown, &on("root", &[]));
        assert!(shown.press());

        let entry = shown.entry.as_ref().expect("the entry is up");
        assert_eq!((entry.asks(), entry.query.typed()), ("Pin: ", "4417"));
        assert!(entry.obscured());
    }

    /// The grove whose bead, awaiting a human, stores the surface `stored`
    /// where the `inputs` fixture's bead stores its own.
    fn storing(stored: String) -> Snapshot {
        storing_for("inputs", stored)
    }

    /// The grove whose bead, awaiting a human, stores the surface `stored`
    /// where the fixture `name`'s bead stores its own.
    fn storing_for(name: &str, stored: String) -> Snapshot {
        let mut snapshot = labelled_grove(name, AWAITING_A_HUMAN);
        for tree in &mut snapshot.collected {
            Arc::make_mut(tree).beads[0]
                .metadata
                .insert(SURFACE_KEY.to_string(), stored.clone());
        }
        snapshot.trees = snapshot.collected.clone();
        snapshot
    }

    /// The bead window opened over the bead `fixture` names, at a width
    /// that wraps none of the fixtures' lines.
    fn window_over_fixture(fixture: &Fixture, description: &str) -> Vec<String> {
        let mut shown = shown(a_grove_holding(fixture, description));
        assert!(shown.apply(Action::ShowBead));
        let page = bead_page(&mut shown, 120, 40);
        assert_eq!(
            page[0],
            format!("◐ {}  a bead in the grove", fixture.bead()),
            "the window is over the fixture's bead"
        );
        page
    }

    /// The rows of `page` from its `DESCRIPTION` heading to the last row
    /// that says anything.
    fn description_of(page: &[String]) -> &[String] {
        let from = page
            .iter()
            .position(|row| row == "DESCRIPTION")
            .expect("a description section");
        let to = page
            .iter()
            .rposition(|row| !row.is_empty())
            .expect("a row saying something");
        &page[from..=to]
    }

    /// The description of the shared fixtures' bead whose surface replaces
    /// part of it, as the window draws it where no surface is drawn: whole,
    /// but for its marker lines.
    const REPLACED_PART_WITHOUT_SURFACE: [&str; 10] = [
        "The north berth needs dredging before the spring tides, and two tenders came back.",
        "",
        "Pick one:",
        "",
        "• Gull Rock Dredging, £4,200, no silt survey",
        "• Tamar Marine, £5,100, survey included",
        "",
        "I recommend Tamar Marine, because the berth needs the survey anyway.",
        "",
        "The harbour master signs the award once it is picked.",
    ];

    /// Over the shared fixtures' bead whose surface replaces part of its
    /// description, the window draws the rest of the description, then the
    /// surface under it, and none of the part the surface replaces.
    #[test]
    fn the_window_draws_a_surface_under_the_description_without_the_part_it_replaces() {
        let replaced = fixture("replaced-part");
        let page = window_over_fixture(&replaced, replaced.text("description"));
        assert_eq!(
            description_of(&page),
            [
                "DESCRIPTION",
                "The north berth needs dredging before the spring tides, and two tenders came back.",
                "",
                "The harbour master signs the award once it is picked.",
                "",
                "the bead's A2UI surface, in place of part of its description",
                "Which tender?",
                "○ Gull Rock Dredging, £4,200, no silt survey",
                "◉ Tamar Marine, £5,100, survey included",
                "",
                "Recommended: Tamar Marine, because the berth needs the survey anyway.",
                "",
                "[ Award it ]",
            ]
        );
        for replaced in [
            "Pick one:",
            "I recommend Tamar Marine, because the berth needs the survey anyway.",
        ] {
            assert!(
                !page.iter().any(|row| row == replaced),
                "{replaced:?} is drawn: {page:#?}"
            );
        }
    }

    /// Over a bead whose surface the window cannot draw, for each reason a
    /// shared fixture gives, the window says why and draws the description
    /// whole but for its marker lines.
    #[test]
    fn a_surface_the_window_cannot_draw_leaves_the_description_whole_under_the_reason() {
        let description = fixture("replaced-part").text("description").to_string();
        let refused: Vec<Fixture> = fixtures()
            .into_iter()
            .filter(|fixture| fixture.expect["draws"] == false)
            .collect();
        assert!(
            !refused.is_empty(),
            "the fixtures hold a surface no viewer draws"
        );
        for fixture in refused {
            let page = window_over_fixture(&fixture, &description);
            let section = description_of(&page);
            assert_eq!(section[0], "DESCRIPTION");
            assert!(
                section[1].starts_with("the A2UI surface is not drawn: "),
                "{}: {section:#?}",
                fixture.name
            );
            // The reason wraps where it is long, so the description is
            // what comes last.
            let reason = section.len() - REPLACED_PART_WITHOUT_SURFACE.len();
            assert!(reason > 1, "{}: {section:#?}", fixture.name);
            assert_eq!(
                section[reason..],
                REPLACED_PART_WITHOUT_SURFACE,
                "{}",
                fixture.name
            );
        }
    }

    /// The configuration names the key, and with none named the window
    /// draws the description whatever a bead holds.
    #[test]
    fn with_no_surface_key_configured_the_window_draws_the_description() {
        let mut shown = shown(a_surfaced_grove(2));
        shown.drawing.surface_key = None;
        assert!(shown.apply(Action::ShowBead));

        let inner = bead_page(&mut shown, 90, 30);
        assert!(
            inner.contains(&"what grv-1 is about".to_string())
                && !inner.contains(&"Fell the old oak?".to_string()),
            "{inner:#?}"
        );
    }

    /// The window asks for the picture of an Image it draws only once the
    /// reader has opened the Modal that holds it.
    #[test]
    fn the_window_asks_for_a_picture_inside_a_modal_once_it_is_opened() {
        const CHART: &str = "https://charts.example.org/north-berth.png";
        let caption = r#"{"id": "soundings_when", "component": "Text", "variant": "caption", "text": "Taken on the morning tide."}"#;
        let image = format!(
            r#"{{"id": "soundings_when", "component": "Image", "url": "{CHART}", "description": "Depth chart of the north berth"}}"#
        );
        let stored = fixture("modal").stored;
        assert!(
            stored.contains(caption),
            "the modal fixture has its caption"
        );
        let (mut shown, ..) = pressing("modal", AWAITING_A_HUMAN);
        shown.collected(storing_for("modal", stored.replace(caption, &image)));
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        shown.pictured = Pictured::new(Box::new(AskedForPictures(asked.clone())));
        assert!(shown.draws_pictures(true));
        bead_view(&mut shown, 120, 40);
        shown.want_pictures(Showing::Bead);
        assert!(asked.borrow().is_empty(), "the Modal is closed");

        ring_on(&mut shown, &on("soundings", &[1]));
        assert!(shown.press());
        shown.want_pictures(Showing::Bead);
        assert_eq!(*asked.borrow(), [CHART]);
    }

    /// Once the terminal has said it draws pictures, a window over a bead
    /// whose surface names an Image asks for the picture, and draws it in
    /// placeholder cells once it has come back. Until the terminal says so,
    /// the window draws the Image's link and asks for nothing.
    #[test]
    fn the_window_draws_an_images_picture_once_the_terminal_says_it_draws_pictures() {
        const CHART: &str = "https://charts.example.org/north-berth.png";
        let stored = serde_json::json!({"version": "1.0", "createSurface": {
            "surfaceId": "grv-1",
            "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components": [{"id": "root", "component": "Image", "url": CHART,
                "description": "Depth chart of the north berth"}],
        }})
        .to_string();
        let mut snapshot = a_grove_of(Vec::new());
        for tree in &mut snapshot.collected {
            let tree = Arc::make_mut(tree);
            tree.beads[0]
                .metadata
                .insert(SURFACE_KEY.to_string(), stored.clone());
        }
        snapshot.trees = snapshot.collected.clone();
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut shown = shown(snapshot);
        shown.pictured = Pictured::new(Box::new(AskedForPictures(asked.clone())));
        assert!(shown.apply(Action::ShowBead));
        let pictured = |page: &[String]| page.iter().any(|row| row.contains('\u{10EEEE}'));

        shown.want_pictures(Showing::Bead);
        let page = bead_page(&mut shown, 120, 40);
        assert!(asked.borrow().is_empty());
        assert!(!pictured(&page), "{page:#?}");
        assert!(page.iter().any(|row| row.contains(CHART)), "{page:#?}");

        assert!(shown.draws_pictures(true));
        shown.want_pictures(Showing::Bead);
        assert_eq!(*asked.borrow(), [CHART]);
        let png = png_of(160, 80);
        assert!(shown.fetched(Fetched {
            url: CHART.to_string(),
            png: Some(Png {
                bytes: png,
                width: 160,
                height: 80,
            }),
        }));
        assert!(
            shown.pictured.sending().contains("\x1b_Ga=t,"),
            "the picture is sent"
        );
        let page = bead_page(&mut shown, 120, 40);
        assert!(
            !pictured(&page),
            "drawn before the terminal holds it: {page:#?}"
        );

        assert!(shown.holds_picture(crate::tui::pictured::FIRST_ID, true));
        let page = bead_page(&mut shown, 120, 40);
        assert!(pictured(&page), "{page:#?}");
        assert!(page.iter().any(|row| row.contains(CHART)), "{page:#?}");
        assert!(
            bead_view_sent(&mut shown, 120, 40).contains("\x1b_Ga=p,U=1,"),
            "the terminal is told where the picture goes"
        );

        // Scrolled so that the picture's first row is above the window, the
        // rows still drawn tell the terminal where the picture goes.
        let first_row = "\u{10EEEE}\u{0305}\u{0305}";
        let partway = |page: &[String]| {
            page.first()
                .is_some_and(|row| row.contains('\u{10EEEE}') && !row.contains(first_row))
        };
        while !partway(&bead_page(&mut shown, 120, 9)) {
            assert!(shown.scroll(Motion::NextRow), "the picture scrolls partway");
        }
        assert!(
            bead_view_sent(&mut shown, 120, 9).contains("\x1b_Ga=p,U=1,"),
            "the terminal is told where a picture scrolled partway goes"
        );
    }

    /// A project's line is not a bead, so there is nothing to show: Enter
    /// there does nothing and says nothing, the same as before.
    #[test]
    fn enter_on_a_row_that_is_not_a_bead_does_nothing() {
        let mut shown = shown(a_described_grove(6));
        assert!(shown.select(0), "onto the project's own line");
        assert_eq!(cursor(&shown), None);
        let before = forest_band(&mut shown, 80, 24);

        assert!(!shown.apply(Action::ShowBead));

        assert_eq!(forest_band(&mut shown, 80, 24), before);
    }

    /// Put the selection on the hidden grove's row: the line over its
    /// project's hidden trees rests shut, so open it and step in.
    fn select_hidden_tree(shown: &mut Shown) {
        let group = shown
            .forest
            .lines()
            .iter()
            .position(|line| {
                matches!(&line.content, Content::Group(group) if group.kind == GroupKind::HiddenTrees)
            })
            .expect("the filter hid the grove");
        assert!(shown.forest.select_line(group));
        shown.apply(Action::ExpandOrChild);
        shown.apply(Action::ExpandOrChild);
    }

    /// A hidden tree's row names its root, so Enter there shows that bead
    /// as it does on any root's row: the filter took the tree off the
    /// screen, not the bead out of hand.
    #[test]
    fn enter_on_a_hidden_trees_row_shows_its_root() {
        let mut shown = shown(a_hidden_grove_above_a_shown_tree());
        select_hidden_tree(&mut shown);
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1")));

        assert!(shown.apply(Action::ShowBead));

        let inner = bead_page(&mut shown, 80, 24);
        assert_eq!(inner[0], "◐ grv-1  a bead in the grove");
    }

    /// Leaving the view puts the reader back on the row it was opened from,
    /// with the forest exactly as they left it: the motions that moved the
    /// bead moved nothing under it.
    #[test]
    fn leaving_the_bead_view_puts_the_reader_back_on_the_same_row() {
        let mut shown = shown(a_described_grove(30));
        forest_band(&mut shown, 80, 12);
        for _ in 0..4 {
            assert!(shown.apply(Action::Move(Motion::NextRow)));
        }
        let at = shown.forest.selected_line();
        let on = cursor(&shown).cloned();
        let before = forest_band(&mut shown, 80, 12);

        assert!(shown.apply(Action::ShowBead));
        bead_view(&mut shown, 80, 5);
        assert!(shown.scroll(Motion::NextRow), "the view had rows to scroll");
        assert!(shown.scroll(Motion::LastRow));
        bead_view(&mut shown, 80, 5);

        assert_eq!(shown.forest.selected_line(), at);
        assert_eq!(cursor(&shown).cloned(), on);
        assert_eq!(forest_band(&mut shown, 80, 12), before);
    }

    // ---- following a bead the window names --------------------------------

    /// A grove whose first child names three beads: its parent, which the
    /// forest draws; a bead the tracker's answer does not hold, which it
    /// cannot; and a sibling, which it does.
    ///
    /// The unfollowable one sits in the middle on purpose — the ring has to
    /// step over it rather than stop at it, and a fixture with it at either
    /// end would pass on a ring that simply stopped.
    fn a_grove_that_names_its_beads() -> Snapshot {
        let mut snapshot = a_described_grove(6);
        let names = |id: &str, edge: Edge, status: Option<Status>| Related {
            id: id.to_string(),
            project: None,
            edge,
            status,
            title: Some("a bead in the grove".to_string()),
        };
        for tree in &mut snapshot.collected {
            let tree = Arc::make_mut(tree);
            for node in &mut tree.beads {
                if node.id != "grv-1.1" {
                    continue;
                }
                node.parent = Some(names("grv-1", Edge::ParentChild, Some(Status::InProgress)));
                node.depends_on = vec![names("grv-404", Edge::Blocks, None)];
                node.blocks = vec![names("grv-1.2", Edge::Blocks, Some(Status::InProgress))];
            }
        }
        snapshot.trees = snapshot.collected.clone();
        snapshot
    }

    /// The same grove naming one more bead: one the tracker answered for, with
    /// a status and a title, that no tree the forest draws holds. `bd list
    /// --all` makes that an ordinary case — the answer is the whole project
    /// and the trees are what hangs under the roots the config names — and it
    /// is the case `grv-404` cannot stand in for, because a bead the answer
    /// has nothing for is drawn as a row of its own whatever the forest says.
    fn a_grove_naming_a_bead_under_no_root() -> Snapshot {
        let mut snapshot = a_grove_that_names_its_beads();
        for tree in &mut snapshot.collected {
            let tree = Arc::make_mut(tree);
            for node in &mut tree.beads {
                if node.id != "grv-1.1" {
                    continue;
                }
                node.blocks.push(Related {
                    id: "grv-9".to_string(),
                    project: None,
                    edge: Edge::Blocks,
                    status: Some(Status::Open),
                    title: Some("a bead under no root".to_string()),
                });
            }
        }
        snapshot.trees = snapshot.collected.clone();
        snapshot
    }

    /// Every run the bead window drew, with the forest beside it left out.
    ///
    /// A run is the window's when it starts at or after the window's left
    /// edge. The forest draws a bead's id in the same blue, so a search over
    /// the whole screen would find the forest's own row and pass whatever the
    /// window drew.
    fn window_runs(shown: &mut Shown, width: u16, height: u16) -> Vec<Run> {
        let (forest, tail, show) = (&mut shown.forest, &shown.tail, &mut shown.show);
        let surface_key = shown.drawing.surface_key.as_deref();
        let painted = screen_of(
            forest,
            tail,
            width,
            height,
            Over::Bead(show, surface_key, None, Pictures::NONE, &shown.unread),
        );
        let left = usize::from(window_of(&painted.rows()).left());
        (0..usize::from(height))
            .flat_map(|y| {
                let mut at = 0;
                painted
                    .row(y)
                    .into_iter()
                    .filter_map(|run| {
                        let starts = at;
                        at += run.said.chars().count();
                        (starts >= left).then_some(run)
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Blue in the window means a bead you can go to, and what answers is the
    /// forest.
    ///
    /// Every test of the rule itself hands the drawing a predicate written in
    /// the test, so all of them would stay green with the production path
    /// wired to one that always said no. This is the one that asks the real
    /// question: two beads the same page names, one the forest draws and one
    /// it does not, and nothing here says which is which.
    #[test]
    fn the_window_colours_the_id_the_forest_can_go_to_and_not_the_one_it_cannot() {
        let mut shown = shown(a_grove_naming_a_bead_under_no_root());
        shown.apply(Action::ExpandOrChild);
        assert!(shown.apply(Action::ShowBead));

        let runs = window_runs(&mut shown, 80, 24);

        let blue = |id: &str| {
            runs.iter()
                .any(|run| run.said == id && run.style.fg == palette::IDENTITY.fg)
        };
        assert!(
            blue("grv-1"),
            "the forest draws the parent, and its id is not blue: {runs:#?}"
        );
        assert!(
            runs.iter().any(|run| run.said.contains("grv-9")),
            "the bead under no root is drawn on no row, so the absence below \
             says nothing: {runs:#?}"
        );
        assert!(
            !blue("grv-9"),
            "no tree holds that bead, and its id is blue: {runs:#?}"
        );
    }

    /// The window open on `grv-1.1`, which is the bead that names the others.
    fn shown_on_the_bead_that_names_beads() -> Shown {
        let mut shown = shown(a_grove_that_names_its_beads());
        shown.apply(Action::ExpandOrChild);
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.1")));
        assert!(shown.apply(Action::ShowBead));
        shown
    }

    /// The window brings what the ring moved to into view, and then leaves
    /// the reader to scroll away from it: `title` is the first row of the
    /// page, which only a window scrolled to the top draws.
    fn scrolls_away_from_the_ring(shown: &mut Shown, title: &str) {
        let reached = bead_page(shown, 120, 8);
        assert_ne!(reached[0], title, "the ring was brought into view");

        assert!(shown.scroll(Motion::FirstRow));
        let scrolled = bead_page(shown, 120, 8);

        assert_eq!(
            scrolled[0], title,
            "the window stayed where it was scrolled"
        );
    }

    /// A reader on a bead the window names can scroll the window off it.
    #[test]
    fn the_window_scrolls_away_from_a_named_bead_the_ring_is_on() {
        let mut shown = shown_on_the_bead_that_names_beads();
        bead_page(&mut shown, 120, 8);
        assert!(shown.apply(Action::NextRelated));
        assert!(shown.apply(Action::NextRelated));

        scrolls_away_from_the_ring(&mut shown, "◐ grv-1.1  a bead in the grove");
    }

    /// A reader on a Button can scroll the window off it.
    #[test]
    fn the_window_scrolls_away_from_a_button_the_ring_is_on() {
        let (mut shown, ..) = pressing("dismiss", AWAITING_A_HUMAN);
        assert!(shown.apply(Action::NextRelated));
        assert!(shown.apply(Action::NextRelated));

        scrolls_away_from_the_ring(
            &mut shown,
            &format!("◐ {}  a bead in the grove", fixture("dismiss").bead()),
        );
    }

    /// `Enter` on a Button the reader has scrolled out of view presses
    /// nothing and brings the Button back, and the next `Enter` presses it.
    #[test]
    fn enter_on_a_button_scrolled_out_of_view_brings_it_back_before_pressing() {
        let (mut shown, writing, _) = pressing("dismiss", AWAITING_A_HUMAN);
        assert!(shown.apply(Action::NextRelated));
        assert!(shown.apply(Action::NextRelated));
        let title = format!("◐ {}  a bead in the grove", fixture("dismiss").bead());
        scrolls_away_from_the_ring(&mut shown, &title);

        assert!(shown.enter());
        assert_eq!(writing.made(), [], "nothing is pressed out of view");
        assert_ne!(
            bead_page(&mut shown, 120, 8)[0],
            title,
            "the Button is back"
        );

        assert!(shown.enter());
        assert_eq!(writing.made().len(), 1, "the Button in view is pressed");
    }

    /// `Enter` on a named bead the reader has scrolled out of view follows
    /// nothing and brings the bead back, and the next `Enter` follows it.
    #[test]
    fn enter_on_a_named_bead_scrolled_out_of_view_brings_it_back_before_following() {
        let mut shown = shown_on_the_bead_that_names_beads();
        bead_page(&mut shown, 120, 8);
        assert!(shown.apply(Action::NextRelated));
        assert!(shown.apply(Action::NextRelated));
        let title = "◐ grv-1.1  a bead in the grove";
        scrolls_away_from_the_ring(&mut shown, title);

        assert!(shown.enter());
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.1")));
        assert_ne!(bead_page(&mut shown, 120, 8)[0], title, "the bead is back");

        assert!(shown.enter());
        assert_ne!(cursor(&shown), Some(&bead("grove", "grv-1.1")));
    }

    /// The ring stands on the surface's Buttons, then the Send under them,
    /// before the beads this one names, as the page draws the description
    /// above the sections naming them, and `Tab` from the Send goes on to the
    /// first bead.
    #[test]
    fn tab_goes_from_the_send_on_to_the_beads_named() {
        let surface = r#"{"version":"1.0","createSurface":{"surfaceId":"grv-1.1",
            "catalogId":"https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components":[{"id":"root","component":"Button","child":"label",
                "action":{"event":{"name":"beads.dismiss"}}},
                {"id":"label","component":"Text","text":"Felled"}]}}"#;
        let mut snapshot = a_grove_that_names_its_beads();
        for tree in &mut snapshot.collected {
            for node in &mut Arc::make_mut(tree).beads {
                if node.id == "grv-1.1" {
                    node.labels = vec![NEEDS_A_HUMAN.to_string()];
                    node.metadata
                        .insert(SURFACE_KEY.to_string(), surface.to_string());
                }
            }
        }
        snapshot.trees = snapshot.collected.clone();
        let mut shown = shown(snapshot);
        shown.apply(Action::ExpandOrChild);
        assert!(shown.apply(Action::ShowBead));
        bead_view(&mut shown, 120, 40);

        assert!(shown.apply(Action::NextRelated));
        assert_eq!(shown.show.on_pressable(), Some(&on("root", &[])));
        control_ringed(&mut shown, &show::Control::Send);
        assert!(shown.apply(Action::NextRelated));
        assert_eq!(
            (shown.show.on_pressable(), shown.show.on()),
            (None, Some("grv-1"))
        );
    }

    /// The same grove, with `grv-1.1` saying in its description which beads
    /// it is about: one the forest draws, and one it does not hold.
    fn a_grove_whose_description_names_beads() -> Snapshot {
        let mut snapshot = a_grove_that_names_its_beads();
        for tree in &mut snapshot.collected {
            let tree = Arc::make_mut(tree);
            for node in &mut tree.beads {
                if node.id == "grv-1.1" {
                    node.row = Printed::saying("Filed as grv-1.4, not grv-77.", "");
                }
            }
        }
        snapshot.trees = snapshot.collected.clone();
        snapshot
    }

    /// A bead the description names gets a row, and the ring steps to it after
    /// the beads the window lists already, and `Enter` goes there.
    #[test]
    fn a_bead_the_description_names_is_listed_and_can_be_followed() {
        let mut shown = shown(a_grove_whose_description_names_beads());
        shown.apply(Action::ExpandOrChild);
        assert!(shown.apply(Action::ShowBead));

        let page = bead_page(&mut shown, 80, 30);
        assert!(
            page.iter().any(|row| row == "MENTIONS"),
            "no section for the bead the description names: {page:#?}"
        );
        assert!(
            page.iter()
                .all(|row| !(row.starts_with('·') && row.contains("grv-77"))),
            "a bead no tree draws got a row: {page:#?}"
        );

        for _ in 0..3 {
            assert!(shown.apply(Action::NextRelated));
        }
        assert_eq!(shown.related_key(), Some(bead("grove", "grv-1.4")));
        assert!(shown.follow_related());
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.4")));
    }

    /// The window open on `grv-1.1` in the grove whose description names
    /// beads, so the ring has several stops.
    fn shown_on_a_ring_of_several() -> Shown {
        let mut shown = shown(a_grove_whose_description_names_beads());
        shown.apply(Action::ExpandOrChild);
        assert!(shown.apply(Action::ShowBead));
        shown
    }

    /// `Shift+Tab` steps the ring back the way `Tab` brought it, so a reader
    /// who went one too far lands where they meant to be.
    #[test]
    fn shift_tab_steps_the_ring_back_to_where_tab_had_it() {
        let mut shown = shown_on_a_ring_of_several();
        assert!(shown.apply(Action::NextRelated));
        let first = shown.related_key();
        assert!(shown.apply(Action::NextRelated));
        assert_ne!(shown.related_key(), first, "the second Tab moved on");

        assert!(shown.apply(Action::PreviousRelated));

        assert_eq!(shown.related_key(), first);
    }

    /// `Shift+Tab` on the first stop of the ring comes round to the last,
    /// the one `Tab` reaches just before it comes round to the first.
    #[test]
    fn shift_tab_on_the_first_stop_comes_round_to_the_last() {
        let mut walked = shown_on_a_ring_of_several();
        let stops: Vec<_> = (0..20)
            .map(|_| {
                assert!(walked.apply(Action::NextRelated));
                walked.related_key()
            })
            .collect();
        let round = stops
            .iter()
            .skip(1)
            .position(|stop| *stop == stops[0])
            .expect("Tab comes round to the first stop");
        let last = stops[round].clone();
        assert_ne!(last, stops[0], "the ring has more than one stop");

        let mut shown = shown_on_a_ring_of_several();
        assert!(shown.apply(Action::NextRelated));
        assert!(shown.apply(Action::PreviousRelated));

        assert_eq!(shown.related_key(), last);
    }

    /// The window opens on no reference at all, so `Enter` still means what it
    /// meant before there were any: focus the pane.
    #[test]
    fn the_window_opens_on_none_of_the_beads_it_names() {
        let mut shown = shown_on_the_bead_that_names_beads();

        assert_eq!(shown.show.on(), None);
        assert!(!shown.follow_related(), "nothing to follow from nowhere");
    }

    /// `Tab` puts it on the first bead this one names that the forest can
    /// take the reader to — here its parent, which is the root above it.
    #[test]
    fn tab_puts_the_window_on_the_first_bead_it_can_follow() {
        let mut shown = shown_on_the_bead_that_names_beads();

        assert!(shown.apply(Action::NextRelated));

        assert_eq!(shown.show.on(), Some("grv-1"));
        assert_eq!(
            shown.related_key(),
            Some(bead("grove", "grv-1")),
            "the ring is on the parent, which is the tree's root"
        );
    }

    /// `grv-404` is drawn on the page and says the answer does not hold it.
    /// The ring steps over it to the sibling below, so no ring the reader can
    /// see is an `Enter` that does nothing.
    #[test]
    fn the_ring_steps_over_a_bead_the_forest_cannot_go_to() {
        let mut shown = shown_on_the_bead_that_names_beads();
        assert!(shown.apply(Action::NextRelated));

        assert!(shown.apply(Action::NextRelated));

        assert_eq!(
            shown.related_key(),
            Some(bead("grove", "grv-1.2")),
            "the ring landed on the bead in the middle, which goes nowhere"
        );
    }

    /// A bead named in two sections, such as a child that also waits on this
    /// one, is one stop of the ring. The ring stands on a bead rather than a
    /// row, so a second stop on the same bead would read back as the first,
    /// and `Tab` would never reach the beads named after it.
    #[test]
    fn the_ring_stops_once_on_a_bead_named_in_two_sections() {
        let mut snapshot = a_grove_that_names_its_beads();
        for tree in &mut snapshot.collected {
            let tree = Arc::make_mut(tree);
            for node in &mut tree.beads {
                if node.id != "grv-1.1" {
                    continue;
                }
                let named = |id: &str, edge: Edge| Related {
                    id: id.to_string(),
                    project: None,
                    edge,
                    status: Some(Status::Open),
                    title: Some("a bead in the grove".to_string()),
                };
                node.children = vec![named("grv-1.2", Edge::ParentChild)];
                node.blocks = vec![
                    named("grv-1.2", Edge::Blocks),
                    named("grv-1.3", Edge::Blocks),
                ];
            }
        }
        snapshot.trees = snapshot.collected.clone();
        let mut shown = shown(snapshot);
        shown.apply(Action::ExpandOrChild);
        assert!(shown.apply(Action::ShowBead));

        let mut stops = Vec::new();
        for _ in 0..4 {
            assert!(shown.apply(Action::NextRelated));
            stops.push(shown.show.on().map(str::to_string));
        }

        assert_eq!(
            stops,
            ["grv-1", "grv-1.2", "grv-1.3", "grv-1"].map(|id| Some(id.to_string()))
        );
    }

    /// A collection can rewrite what the bead the reader is on names, and the
    /// ring stays on the bead rather than on the row.
    ///
    /// `codex review` on this change, and it is right: while the ring was an
    /// ordinal it survived a reordering and came to stand for a different
    /// bead — so the ring appeared not to move, and `Enter` went somewhere
    /// nobody had pointed at. There is nothing on the screen to say it has
    /// happened, which is what makes it worth a test rather than a caveat.
    #[test]
    fn a_collection_that_reorders_what_a_bead_names_leaves_the_ring_on_its_bead() {
        let mut shown = shown_on_the_bead_that_names_beads();
        assert!(shown.apply(Action::NextRelated));
        assert_eq!(shown.related_key(), Some(bead("grove", "grv-1")));

        shown.collected(what_the_bead_names_reordered());

        assert_eq!(
            shown.related_key(),
            Some(bead("grove", "grv-1")),
            "the ring moved to whatever took that row"
        );
    }

    /// And a collection that stops the bead naming it takes the ring off
    /// altogether. A ring is an offer to press `Enter`, and the offer goes
    /// when what it points at does.
    #[test]
    fn a_collection_that_drops_the_bead_the_ring_is_on_takes_the_ring_off() {
        let mut shown = shown_on_the_bead_that_names_beads();
        assert!(shown.apply(Action::NextRelated));
        assert_eq!(shown.related_key(), Some(bead("grove", "grv-1")));

        shown.collected(a_described_grove(6));

        assert_eq!(shown.show.on(), None);
        assert!(
            !shown.follow_related(),
            "Enter still goes somewhere from a ring that is not drawn"
        );
    }

    /// A collection reaches the window the reader is looking at, and none of
    /// the ones parked behind it on the way back — so the way back is where a
    /// ring the collection invalidated arrives, one press after it could have
    /// been settled.
    ///
    /// `codex review` on this change, and it is right: the first fix settled
    /// only the current `Show`, so retracing restored a ring drawn on a bead
    /// the reader could no longer go to, and `Enter` fell through to focusing
    /// the pane. Same class as the finding above it, one level up.
    #[test]
    fn a_ring_the_collection_invalidated_is_settled_by_the_way_back_too() {
        let mut shown = shown_on_the_bead_that_names_beads();
        assert!(shown.apply(Action::NextRelated));
        assert!(shown.follow_related());
        shown.collected(a_described_grove(6));

        assert!(shown.retrace());

        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.1")));
        assert_eq!(
            shown.show.on(),
            None,
            "the way back restored a ring on a bead that is no longer named"
        );
    }

    /// The same beads, named in the other order — so an ordinal kept across
    /// the collection stands for a different bead while the reader's ring has
    /// not moved.
    fn what_the_bead_names_reordered() -> Snapshot {
        let mut snapshot = a_grove_that_names_its_beads();
        for tree in &mut snapshot.collected {
            let tree = Arc::make_mut(tree);
            for node in &mut tree.beads {
                if node.id != "grv-1.1" {
                    continue;
                }
                let parent = node.parent.take().expect("the fixture names a parent");
                node.blocks = vec![parent];
                node.parent = None;
                node.depends_on = vec![Related {
                    id: "grv-1.2".to_string(),
                    project: None,
                    edge: Edge::Blocks,
                    status: Some(Status::InProgress),
                    title: Some("a bead in the grove".to_string()),
                }];
            }
        }
        snapshot.trees = snapshot.collected.clone();
        snapshot
    }

    /// The move the whole feature is for, and the assertion is that the
    /// window is *still up* rather than anything about the bead it now shows.
    ///
    /// `bead_still_shown` closes the window when the selection leaves the bead
    /// `viewing` names, to catch a collection moving it out from under the
    /// reader. A follow moves the selection deliberately, and a guard written
    /// for the involuntary move cannot tell one from the other — so a follow
    /// that did not write `viewing` would close the window on the very press
    /// that asked for the bead.
    #[test]
    fn following_a_bead_moves_the_selection_to_it_and_leaves_the_window_up() {
        let mut shown = shown_on_the_bead_that_names_beads();
        assert!(shown.apply(Action::NextRelated));

        assert!(shown.follow_related());

        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1")));
        assert!(
            shown.bead_still_shown(),
            "the window closed on the press that asked for the bead"
        );
    }

    /// The window is drawn from the selection, so following one redraws it on
    /// the bead arrived at without anything asking it to.
    #[test]
    fn the_window_shows_the_bead_that_was_followed_to() {
        let mut shown = shown_on_the_bead_that_names_beads();
        assert!(shown.apply(Action::NextRelated));
        assert!(shown.follow_related());

        let inner = bead_page(&mut shown, 80, 12);

        assert!(inner.iter().any(|row| row.contains("grv-1 ")), "{inner:#?}");
    }

    /// Going back is the bead followed from, and the row of it that was
    /// followed — landing at the top of the bead would lose the reader's
    /// place in a bead they had scrolled through.
    #[test]
    fn going_back_returns_to_the_bead_followed_from_and_the_ring_it_was_on() {
        let mut shown = shown_on_the_bead_that_names_beads();
        assert!(shown.apply(Action::NextRelated));
        let was = shown.show.clone();
        assert!(shown.follow_related());

        assert!(shown.retrace());

        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.1")));
        assert_eq!(shown.show, was, "the window is where it was left");
        assert!(shown.bead_still_shown(), "the way back closed the window");
    }

    /// A listing made while the window was on one bead was made before the
    /// reader came to the next, so each waits for one of its own.
    #[test]
    fn each_bead_the_window_comes_to_waits_for_the_agents_to_be_listed() {
        let mut shown = shown_on_the_bead_that_names_beads();
        let unlisted = |shown: &Shown| {
            let node = show::selected(&shown.forest).expect("the window is on a bead");
            shown.unread.of(node) == crate::view::unread::Unread::AgentsUnlisted
        };
        assert!(unlisted(&shown), "the bead it was opened on");

        shown.unread.agents_listed(true);
        assert!(shown.apply(Action::NextRelated));
        assert!(shown.follow_related());
        assert!(unlisted(&shown), "the bead followed to");

        shown.unread.agents_listed(true);
        assert!(shown.retrace());
        assert!(unlisted(&shown), "the bead gone back to");
    }

    /// On the bead the window was opened on there is nowhere further back, and
    /// saying so is what leaves the view for the forest.
    #[test]
    fn there_is_nowhere_back_from_the_bead_the_window_was_opened_on() {
        let mut shown = shown_on_the_bead_that_names_beads();

        assert!(!shown.retrace());
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.1")));
    }

    /// The way back out of a window is the forest it was opened over, whatever
    /// the last one was opened over: a reader who followed three beads, left,
    /// and opened another has no way back to the first three and does not
    /// expect one.
    #[test]
    fn opening_the_window_again_forgets_the_way_back() {
        let mut shown = shown_on_the_bead_that_names_beads();
        assert!(shown.apply(Action::NextRelated));
        assert!(shown.follow_related());

        assert!(shown.apply(Action::ShowBead));

        assert!(!shown.retrace(), "a way back to a window that was left");
        assert_eq!(shown.show.on(), None, "and no ring carried over with it");
    }

    /// Opening the view again starts it from the top: a reader who scrolled
    /// one bead to the end and opened another wants the other's start.
    #[test]
    fn opening_the_bead_view_starts_it_at_the_top() {
        let mut shown = shown(a_described_grove(6));
        assert!(shown.apply(Action::ShowBead));
        bead_view(&mut shown, 80, 6);
        assert!(shown.scroll(Motion::LastRow));

        assert!(shown.apply(Action::Move(Motion::NextRow)));
        assert!(shown.apply(Action::ShowBead));

        let inner = bead_page(&mut shown, 80, 6);
        assert_eq!(inner[0], "◐ grv-1.1  a bead in the grove");
    }

    /// A collection that leaves the selection on its bead leaves the view
    /// on it too, however the rows around it moved.
    #[test]
    fn a_collection_that_keeps_the_selection_on_its_bead_keeps_the_view_on_it() {
        let mut shown = shown(a_described_grove(6));
        shown.apply(Action::ExpandOrChild);
        shown.apply(Action::Move(Motion::LastRow));
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.6")));
        assert!(shown.apply(Action::ShowBead));

        let mut reordered = a_grove_reordered(6);
        for tree in &mut reordered.collected {
            let tree = Arc::make_mut(tree);
            for node in &mut tree.beads {
                node.row = Printed::saying(&format!("what {} is about", node.id), "");
            }
        }
        reordered.trees = reordered.collected.clone();
        shown.collected(reordered);

        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.6")));
        assert!(shown.bead_still_shown());
        assert!(bead_page(&mut shown, 80, 24).contains(&"what grv-1.6 is about".to_string()));
    }

    /// A collection that drops the bead the view was opened on moves the
    /// selection onto the nearest forebear that survived — which is another
    /// bead, and not the one the reader opened. The view says it is no
    /// longer on its bead, so the loop can take it down rather than draw
    /// the forebear under the title the reader opened.
    #[test]
    fn a_collection_that_drops_the_bead_the_view_is_on_says_the_view_is_off_it() {
        let mut shown = shown(a_described_grove(6));
        shown.apply(Action::ExpandOrChild);
        shown.apply(Action::Move(Motion::LastRow));
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.6")));
        assert!(shown.apply(Action::ShowBead));

        shown.collected(a_described_grove(3));

        assert_ne!(cursor(&shown), Some(&bead("grove", "grv-1.6")));
        assert!(!shown.bead_still_shown());
    }

    /// `Clear` is what stops the trees showing between the rows. Every row
    /// inside the border is asserted to hold nothing of the forest.
    #[test]
    fn no_forest_shows_through_the_bead_window() {
        let mut shown = shown(a_described_grove(30));
        assert!(shown.apply(Action::ShowBead));

        let rows = bead_view(&mut shown, 80, 24);
        let inside = rows.iter().filter(|row| row.starts_with('│'));

        for row in inside {
            assert!(
                !row.contains("grv-1."),
                "a row of the forest shows through the window: {row:?}"
            );
        }
    }

    /// The same grove with a live agent on every bead, so that moving the
    /// selection changes which pane the tail is reading.
    fn a_staffed_grove(beads: usize) -> Snapshot {
        let mut snapshot = a_grove(beads);
        for tree in &mut snapshot.collected {
            let tree = Arc::make_mut(tree);
            for (at, node) in tree.beads.iter_mut().enumerate() {
                node.agent = Some(AgentRef {
                    pane: pane_key(&format!("w:p{at}")),
                    pane_status: PaneStatus::Working,
                    title: None,
                    source: JoinSource::AgentPane,
                    agent_session: None,
                });
            }
        }
        snapshot.trees = snapshot.collected.clone();
        snapshot
    }

    /// A click is another way to move the selection and not another kind of
    /// selection. Where a keystroke would have taken the tail, a click that
    /// lands on the same row has to take it to the same place — the tail
    /// going stale under the pointer is a screen that quietly disagrees with
    /// itself.
    #[test]
    fn a_click_takes_the_tail_with_it_exactly_as_a_keystroke_does() {
        let mut by_key = shown(a_staffed_grove(6));
        by_key.apply(Action::Move(Motion::LastRow));

        let mut by_click = shown(a_staffed_grove(6));
        let at_rest = by_click.tailing.clone();
        assert!(by_click.select(by_key.forest.selected_line()));

        assert_ne!(
            by_key.tailing, at_rest,
            "the fixture has to move the tail at all"
        );
        assert_eq!(by_click.tailing, by_key.tailing);
    }

    /// A click selects the line the forest drew on that row. Which line that
    /// is is a question about the screen rather than about the click: a
    /// forest scrolled under its window draws a different line on the same
    /// row, and a click that answered from the row alone would select the
    /// wrong bead on every screen the forest has outgrown.
    #[test]
    fn a_click_selects_the_line_the_forest_drew_on_that_row() {
        let screen = Rect::new(0, 0, 60, 24);
        let mut shown = shown(a_grove(30));
        let band = draw::regions(screen, shown.forest.lines().len(), shown.tail_band).forest;

        assert!(shown.clicked(screen, band.y + 3));
        assert_eq!(shown.forest.selected_line(), 3);

        to_the_last_row(&mut shown);
        let last = shown.forest.selected_line();
        assert!(
            last + 1 > band.height as usize,
            "the grove has to outgrow the band for the scroll to be the \
             difference between the two clicks"
        );
        assert!(shown.clicked(screen, band.y));
        assert_eq!(
            shown.forest.selected_line(),
            last + 1 - band.height as usize,
            "the last line is on the band's last row, so its first row holds \
             the line a bandful before it"
        );
    }

    /// A click after the wheel selects the line under the pointer. The wheel
    /// moves the forest's view and leaves the selection where it was, so the
    /// line a click names is the one the scrolled view drew on that row. An
    /// inverse that took its offset from the selection would name the first
    /// line of the forest instead.
    #[test]
    fn a_click_after_the_wheel_selects_the_line_the_scrolled_view_drew_on_that_row() {
        let screen = Rect::new(0, 0, 60, 24);
        let mut shown = shown(a_grove(30));
        let band = draw::regions(screen, shown.forest.lines().len(), shown.tail_band).forest;
        forest_band(&mut shown, 60, 24);
        let was = shown.forest.selected_line();

        assert!(shown.scrolled(Notch::Down));
        assert_eq!(
            shown.forest.selected_line(),
            was,
            "the wheel moved the selection"
        );
        let drawn = forest_band(&mut shown, 60, 24);
        assert!(shown.clicked(screen, band.y));

        let selected = shown.forest.selected_line();
        assert_ne!(
            selected, was,
            "the click read the view as it was unscrolled"
        );
        let id = &cursor(&shown).expect("the click landed on a bead").id;
        let as_drawn = format!("{} ", id.trim_start_matches("grv-1"));
        assert!(
            drawn[0].contains(&as_drawn),
            "the click selected {id}, and the top row drew {:?}",
            drawn[0]
        );
    }

    /// The tail is an echo of a pane and the key row is a legend. A click on
    /// either holds nothing the selection could sit on, and leaves it where
    /// it was.
    #[test]
    fn a_click_beneath_the_forest_selects_nothing() {
        let screen = Rect::new(0, 0, 60, 24);
        let mut shown = shown(a_grove(30));
        let bands = draw::regions(screen, shown.forest.lines().len(), shown.tail_band);
        shown.clicked(screen, bands.forest.y + 3);
        let selected = shown.forest.selected_line();

        for row in [bands.tail.y, bands.keys.y] {
            assert!(!shown.clicked(screen, row), "the click at row {row} moved");
            assert_eq!(shown.forest.selected_line(), selected);
        }
    }

    /// A click on a reference the forest can reach goes to that bead, and
    /// leaves the way back behind it — the same path `Enter` on the ring
    /// takes, with the ring put where the pointer is.
    #[test]
    fn a_click_on_a_reference_goes_to_the_bead_it_names() {
        let mut shown = shown_on_the_bead_that_names_beads();
        let rows = bead_view(&mut shown, WIDE, TALL);

        assert_eq!(
            shown.clicked_bead(over(WIDE, TALL), 0, drawn_on(&rows, "↑ ")),
            Landed::Followed
        );

        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1")));
        assert!(
            shown.retrace(),
            "the click left no way back to the bead it followed from"
        );
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.1")));
    }

    /// A click on a reference the forest cannot take the reader to goes
    /// nowhere and leaves the ring where it was.
    ///
    /// The ring is an offer to press `Enter`, so one left sitting on a bead
    /// the reader pointed at and did not arrive at is a move they never asked
    /// for — and the next `Tab` would step on from a place they have never
    /// been.
    #[test]
    fn a_click_on_a_reference_the_forest_cannot_reach_goes_nowhere() {
        let mut shown = shown_on_the_bead_that_names_beads();
        let rows = bead_view(&mut shown, WIDE, TALL);
        let was = shown.show.on().map(str::to_string);

        assert_eq!(
            shown.clicked_bead(over(WIDE, TALL), 0, drawn_on(&rows, "grv-404")),
            Landed::Nothing
        );

        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.1")));
        assert_eq!(shown.show.on().map(str::to_string), was);
    }

    /// A click on the page that names no bead goes nowhere, so a reader who
    /// aims at a reference and misses by a row keeps the window.
    #[test]
    fn a_click_on_the_page_that_names_no_bead_goes_nowhere() {
        let mut shown = shown_on_the_bead_that_names_beads();
        let rows = bead_view(&mut shown, WIDE, TALL);

        assert_eq!(
            shown.clicked_bead(over(WIDE, TALL), 0, drawn_on(&rows, "PARENT")),
            Landed::Nothing
        );
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.1")));
    }

    /// A click off the page — the window's own border, or the foot's row
    /// beneath it — is what takes the window away.
    #[test]
    fn a_click_off_the_page_takes_the_window_away() {
        let mut shown = shown_on_the_bead_that_names_beads();
        let rows = bead_view(&mut shown, WIDE, TALL);
        let window = window_of(&rows);
        assert_eq!(window.y, 0, "the window starts on the screen's first row");

        for row in [window.y, window.bottom() - 1, window.bottom()] {
            assert_eq!(
                shown.clicked_bead(over(WIDE, TALL), 0, row),
                Landed::Away,
                "the click at row {row} did not take the window away: {rows:#?}"
            );
        }
    }

    /// The window `offered` hands a 120-column screen shows the whole of a
    /// title too long to fit across it. `show.rs` pins the wrapping at a
    /// width of its own choosing, and this is the width a reader's terminal
    /// gives it.
    #[test]
    fn the_bead_window_on_a_wide_screen_shows_the_whole_of_a_long_title() {
        const A_LONG_TITLE: &str = "Thirty-three of thirty-four forest rows are the terminal's default, so the three an agent is on are found by reading rather than by looking";
        let mut snapshot = a_grove(2);
        for tree in &mut snapshot.collected {
            for node in &mut Arc::make_mut(tree).beads {
                if node.id == "grv-1.1" {
                    node.title = A_LONG_TITLE.to_string();
                }
            }
        }
        snapshot.trees = snapshot.collected.clone();
        let mut shown = shown(snapshot);
        shown.apply(Action::ExpandOrChild);
        assert!(shown.apply(Action::ShowBead));

        let forest = forest_band(&mut shown, 120, 40).join("\n");
        assert!(
            !forest.contains("by looking"),
            "the forest already says the end of the title, so a window that \
             said nothing of it would pass: {forest}"
        );

        let name = bead_page(&mut shown, 120, 40)
            .into_iter()
            .take_while(|row| !row.contains("in_progress"))
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            name.contains(A_LONG_TITLE),
            "the window cut the title: {name:?}"
        );
    }

    /// Wide enough for the window's rows to be drawn whole, and tall enough
    /// for every section of the bead and the foot the window stops above.
    const WIDE: u16 = 80;
    const TALL: u16 = 24;

    /// The whole of a screen of that size.
    fn over(width: u16, height: u16) -> Rect {
        Rect::new(0, 0, width, height)
    }

    /// The row of a drawn screen something was drawn on — read back off the
    /// frame rather than counted out, because where the window falls follows
    /// from the screen's size and the bead's length.
    fn drawn_on(rows: &[String], drawn_as: &str) -> u16 {
        let on = rows
            .iter()
            .position(|row| row.contains(drawn_as))
            .unwrap_or_else(|| panic!("{drawn_as:?} was drawn on no row of {rows:#?}"));
        u16::try_from(on).expect("no screen is that tall")
    }

    /// A quiet grove the live-agent filter hides, drawn ahead of a tree it
    /// keeps, so dropping the filter moves the surviving tree down the
    /// forest rather than leaving it where it already was.
    fn a_hidden_grove_above_a_shown_tree() -> Snapshot {
        let grove = a_grove(6).trees[0].clone();
        let arkham = a_snapshot().trees[0].clone();
        let both = vec![grove, arkham];

        let mut snapshot = Snapshot {
            collected: both,
            projects: vec!["grove".to_string(), "arkham".to_string()],
            ..a_snapshot_of(Vec::new())
        };
        snapshot.refilter(Filter::LiveAgents);
        snapshot
    }

    /// The screen opens on what the band has to say while the provider is still
    /// answering, and asks for the reading rather than waiting on it. The
    /// startup path used to pay the whole of `PATIENCE` before the first
    /// frame, on a screen that had nothing to announce it with.
    #[test]
    fn the_screen_opens_naming_the_pane_it_is_waiting_on() {
        let (shown, panes) = shown_asking(a_staffed_grove(6));

        assert_eq!(
            shown.tail,
            Tail::Reading {
                pane: pane_key(A_SELECTED_PANE)
            }
        );
        assert_eq!(
            panes.reads(),
            [format!("{A_SELECTED_PANE} {}", tail::LINES)],
            "the pane is asked for exactly the lines the band has room for"
        );
    }

    /// A staffed grove whose selected pane the provider says holds `agent`,
    /// on the screen of a reader who crops Claude Code's screen.
    fn shown_cropping_claude_code_over(agent: &str) -> (Shown, Asking) {
        let mut snapshot = a_staffed_grove(6);
        snapshot
            .agents
            .pane_agents
            .insert(pane_key(A_SELECTED_PANE), agent.to_string());
        let panes = Asking::default();
        let crops = config::Tail {
            crop: BTreeMap::from([("claude".to_string(), Crop::ClaudeCode)]),
        };
        (
            Shown::of(
                snapshot,
                Box::new(panes.clone()),
                Box::new(io::sink()),
                Box::new(Writing::default()),
                Box::new(Opening::default()),
                Box::new(Asked::default()),
                Vec::new(),
                Drawing { crops, ..drawing() },
                nothing_said(),
                an_instant(),
                Box::new(Unfetched),
            ),
            panes,
        )
    }

    /// A Claude Code screen: what the agent said, then its input box.
    const A_CLAUDE_CODE_SCREEN: [&str; 5] = ["done 14:05", "─────", "❯ move", "─────", "  41%"];

    /// A crop is found by looking at the screen, so the pane is asked for all
    /// of it, and what lands is cut where the crop says.
    #[test]
    fn a_pane_whose_agent_has_a_crop_is_read_whole_and_cropped() {
        let (mut shown, panes) = shown_cropping_claude_code_over("claude");

        assert_eq!(
            panes.reads(),
            [format!("{A_SELECTED_PANE} {}", tail::WHOLE_SCREEN)]
        );
        shown.tailed(read(A_SELECTED_PANE, &A_CLAUDE_CODE_SCREEN), an_instant());
        assert_eq!(
            shown.tail,
            Tail::Pane {
                pane: pane_key(A_SELECTED_PANE),
                lines: vec!["done 14:05".to_string()],
            }
        );
    }

    /// A cropped pane is read whole, and a hidden band reads it no more than
    /// any other pane.
    #[test]
    fn a_hidden_tail_reads_a_cropped_pane_no_more() {
        let (mut shown, panes) = shown_cropping_claude_code_over("claude");
        let opened_on = panes.reads();

        press(&mut shown, KeyCode::Char('t'));
        let later = an_instant() + EVERY * 100;
        shown.tailed(read(A_SELECTED_PANE, &A_CLAUDE_CODE_SCREEN), later);
        shown.reread(later);

        assert_eq!(panes.reads(), opened_on);
    }

    /// A crop is the agent's, so a pane holding an agent the reader gave none
    /// is read and drawn exactly as a pane was before there were crops.
    #[test]
    fn a_pane_whose_agent_has_no_crop_is_tailed_as_before() {
        let (mut shown, panes) = shown_cropping_claude_code_over("codex");

        assert_eq!(
            panes.reads(),
            [format!("{A_SELECTED_PANE} {}", tail::LINES)]
        );
        shown.tailed(read(A_SELECTED_PANE, &A_CLAUDE_CODE_SCREEN), an_instant());
        assert_eq!(
            shown.tail,
            Tail::Pane {
                pane: pane_key(A_SELECTED_PANE),
                lines: A_CLAUDE_CODE_SCREEN.map(str::to_string).to_vec(),
            }
        );
    }

    /// A bead nobody is working names no pane, so there is nothing to ask
    /// the provider and the band says so on its own.
    #[test]
    fn a_row_with_no_pane_asks_the_provider_nothing() {
        let (shown, panes) = shown_asking(a_grove(6));

        assert_eq!(shown.tail, Tail::Silent(phrase::no_agent_to_tail()));
        assert!(panes.reads().is_empty());
    }

    #[test]
    fn what_was_read_for_the_pane_selected_is_what_the_band_shows() {
        let (mut shown, _) = shown_asking(a_staffed_grove(6));

        assert!(shown.tailed(read(A_SELECTED_PANE, &["rebuilt .#larkspur"]), an_instant()));

        assert_eq!(
            shown.tail,
            Tail::Pane {
                pane: pane_key(A_SELECTED_PANE),
                lines: vec!["rebuilt .#larkspur".to_string()],
            }
        );
    }

    /// A reader holding an arrow key down moves faster than a slow provider
    /// answers. Every move asks for the pane it landed on, but only one
    /// question is ever out, so what a run of keystrokes costs is one
    /// call — not one per key — and the band goes on naming the pane it is
    /// waiting for.
    ///
    /// The tail falling behind the selection is the price of the keyboard
    /// never doing so, and it is a decision rather than an accident: the loop
    /// answers every one of these moves at once, and the rows under the
    /// forest arrive when the cursor rests long enough for an answer to land.
    #[test]
    fn moving_faster_than_the_provider_answers_costs_one_read_at_a_time() {
        let (mut shown, panes) = shown_asking(a_staffed_grove(6));
        let opened_on = panes.reads();

        let moved = to_the_last_row(&mut shown);

        assert!(moved > 1, "the forest has rows to move down");
        assert_eq!(
            panes.reads(),
            opened_on,
            "a read was already out, so none of the moves asked for another"
        );
        let resting_on = match &shown.tail {
            Tail::Reading { pane } => pane.clone(),
            other => panic!("the band is still waiting on a pane: {other:?}"),
        };
        assert_ne!(
            resting_on,
            pane_key(A_SELECTED_PANE),
            "the selection left the pane the read is out for"
        );

        // The answer to the read started before any of that arrives, about a
        // pane the reader is nowhere near.
        assert!(
            !shown.tailed(
                read(A_SELECTED_PANE, &["nothing should reach the screen"]),
                an_instant()
            ),
            "an answer about a pane the selection has left changes no screen"
        );

        assert_eq!(
            shown.tail,
            Tail::Reading {
                pane: resting_on.clone()
            },
            "the band still names the pane the cursor is on"
        );
        assert_eq!(
            panes.reads(),
            [
                opened_on,
                vec![format!("{} {}", resting_on.id, tail::LINES)]
            ]
            .concat(),
            "and that pane is what the provider is asked for next"
        );
    }

    /// The pane is read on the band's own clock and not on the collection's:
    /// a collection landing under the same pane leaves the rows on the band
    /// standing and asks the provider for nothing.
    ///
    /// It used to be the other way — the collection was the tick the pane
    /// was re-read on, and a read out when it landed was superseded so the
    /// band would not show the pane as it was. The band's own interval is
    /// what bounds that now, and it is far shorter than a collection's.
    #[test]
    fn a_collection_landing_under_the_pane_leaves_the_band_to_its_own_clock() {
        let grove = a_staffed_grove(6);
        let (mut shown, panes) = shown_asking(grove.clone());
        let opened_on = panes.reads();
        assert!(shown.tailed(read(A_SELECTED_PANE, &["what it says"]), an_instant()));

        shown.collected(grove);

        assert_eq!(
            panes.reads(),
            opened_on,
            "the collection asked the provider for nothing"
        );
        assert_eq!(
            shown.tail,
            Tail::Pane {
                pane: pane_key(A_SELECTED_PANE),
                lines: vec!["what it says".to_string()],
            },
            "and the rows on the band stand"
        );
        assert_eq!(
            shown.rereads_in(an_instant()),
            Some(EVERY),
            "the band's own clock is what reads the pane next"
        );
    }

    /// The bead: the pane is asked for again one interval after the answer
    /// that filled the band, and not before. Nothing on the band changes for
    /// the ask — the rows stand until the answer lands — because a band that
    /// said *reading that pane* four times a second would be a band nobody
    /// could read.
    #[test]
    fn the_pane_is_read_again_one_interval_after_the_answer_that_filled_the_band() {
        let (mut shown, panes) = shown_asking(a_staffed_grove(6));
        let opened_on = panes.reads();
        let answered = an_instant();
        shown.tailed(read(A_SELECTED_PANE, &["what it says"]), answered);
        let filled = shown.tail.clone();

        assert_eq!(shown.rereads_in(answered), Some(EVERY));
        shown.reread(answered + EVERY / 2);
        assert_eq!(panes.reads(), opened_on, "half an interval in, not yet");
        assert_eq!(
            shown.rereads_in(answered + EVERY / 2),
            Some(EVERY / 2),
            "and half is what is left to wait"
        );

        shown.reread(answered + EVERY);

        assert_eq!(
            panes.reads(),
            [
                opened_on,
                vec![format!("{A_SELECTED_PANE} {}", tail::LINES)]
            ]
            .concat(),
            "the interval came round and the pane was asked for"
        );
        assert_eq!(
            shown.tail, filled,
            "the rows stand while the answer is on its way"
        );
        assert_eq!(
            shown.rereads_in(answered + EVERY),
            None,
            "nothing is due while a read is out"
        );
    }

    /// The screen as `Shown` would draw it, with the band hidden or not as
    /// the reader left it.
    fn shown_screen(shown: &mut Shown, width: u16, height: u16) -> Vec<String> {
        painted(
            &mut shown.forest,
            &shown.tail,
            shown.tail_band,
            Over::Nothing,
            Pressed::default(),
            &[],
            &[],
            width,
            height,
        )
        .rows()
    }

    /// `t` takes the band away and the forest draws on its rows, and `t`
    /// again puts it back where it was.
    #[test]
    fn t_gives_the_tails_rows_to_the_forest_and_takes_them_back() {
        let (mut shown, _) = shown_asking(a_grove(30));
        let rule = |screen: &[String]| screen.iter().position(|row| row.starts_with('─'));
        let last_bead = |screen: &[String]| {
            screen
                .iter()
                .rposition(|row| row.contains("a bead in the grove"))
                .expect("the forest draws beads")
        };
        let before = shown_screen(&mut shown, 60, 24);
        let under_the_forest = rule(&before).expect("the band's rule is drawn");

        assert!(press(&mut shown, KeyCode::Char('t')));
        let hidden = shown_screen(&mut shown, 60, 24);

        assert_eq!(rule(&hidden), None, "no band, so no rule: {hidden:#?}");
        assert_eq!(
            last_bead(&hidden),
            22,
            "the forest runs down to the row above the keys: {hidden:#?}"
        );

        assert!(press(&mut shown, KeyCode::Char('t')));
        let back = shown_screen(&mut shown, 60, 24);

        assert_eq!(rule(&back), Some(under_the_forest), "{back:#?}");
        assert_eq!(last_bead(&back), last_bead(&before), "{back:#?}");
    }

    /// Nothing is drawn from a read while the band is hidden, so none is
    /// asked for: not the one an answer already out would have asked for
    /// next, not one on the band's clock, and not one for a pane the
    /// selection moves on to. Bringing the band back asks for the selected
    /// pane at once, and says it is reading rather than show rows as old as
    /// the hiding.
    #[test]
    fn a_hidden_tail_reads_no_pane_until_it_is_shown_again() {
        let (mut shown, panes) = shown_asking(a_staffed_grove(6));
        let opened_on = panes.reads();
        let answered = an_instant();
        shown.tailed(read(A_SELECTED_PANE, &["what it says"]), answered);
        shown.reread(answered + EVERY);
        let reading = panes.reads();
        assert_eq!(reading.len(), opened_on.len() + 1, "a read is out");

        press(&mut shown, KeyCode::Char('t'));
        let later = answered + EVERY * 100;
        shown.tailed(read(A_SELECTED_PANE, &["what it says next"]), later);
        assert_eq!(
            shown.rereads_in(later),
            None,
            "nothing is due while the band is hidden"
        );
        shown.reread(later);
        to_the_last_row(&mut shown);

        assert_eq!(panes.reads(), reading, "nothing was read while hidden");

        press(&mut shown, KeyCode::Char('t'));
        let resting_on = match &shown.tail {
            Tail::Reading { pane } => pane.clone(),
            other => panic!("the band says it is reading: {other:?}"),
        };
        assert_eq!(
            panes.reads(),
            [reading, vec![format!("{} {}", resting_on.id, tail::LINES)]].concat(),
            "the pane the selection rests on is read as the band comes back"
        );
    }

    /// The band is hidden with nothing out and a read due: the due read is
    /// not made.
    #[test]
    fn hiding_the_tail_disarms_the_read_that_was_due() {
        let (mut shown, panes) = shown_asking(a_staffed_grove(6));
        let answered = an_instant();
        shown.tailed(read(A_SELECTED_PANE, &["what it says"]), answered);
        let filled = panes.reads();

        press(&mut shown, KeyCode::Char('t'));
        shown.reread(answered + EVERY);

        assert_eq!(panes.reads(), filled);
        assert_eq!(shown.rereads_in(answered + EVERY), None);
    }

    /// The band over a pane that has stopped changing: read at each interval
    /// until it is waited on. Hands back when the last answer landed.
    fn waiting_on_a_still_pane() -> (Shown, Asking, DateTime<Utc>) {
        let (mut shown, panes) = shown_asking(a_staffed_grove(6));
        let mut now = an_instant();
        shown.tailed(read(A_SELECTED_PANE, &["what it says"]), now);
        while panes.watches().is_empty() {
            now += EVERY;
            shown.reread(now);
            assert!(panes.reads().len() < 10, "the pane is never waited on");
            shown.tailed(read(A_SELECTED_PANE, &["what it says"]), now);
        }
        assert_eq!(panes.watches(), [A_SELECTED_PANE]);
        (shown, panes, now)
    }

    fn drew(pane: &str) -> Answer {
        Answer::Drew {
            pane: pane_key(pane),
        }
    }

    #[test]
    fn a_still_pane_is_not_read_until_it_draws() {
        let (mut shown, panes, now) = waiting_on_a_still_pane();
        let read_so_far = panes.reads().len();

        shown.reread(now + EVERY * 8);
        assert_eq!(panes.reads().len(), read_so_far, "it drew nothing");

        assert!(!shown.tailed(drew(A_SELECTED_PANE), now + EVERY * 8));
        shown.reread(now + EVERY * 8);
        assert_eq!(panes.reads().len(), read_so_far + 1);
    }

    /// The interval holds however fast a pane draws.
    #[test]
    fn a_pane_that_draws_at_once_is_read_no_sooner_than_its_interval() {
        let (mut shown, panes, now) = waiting_on_a_still_pane();
        let read_so_far = panes.reads().len();

        shown.tailed(drew(A_SELECTED_PANE), now + EVERY / 5);

        assert_eq!(shown.rereads_in(now + EVERY / 5), Some(EVERY * 4 / 5));
        shown.reread(now + EVERY / 5);
        assert_eq!(panes.reads().len(), read_so_far);
    }

    #[test]
    fn a_pane_that_starts_changing_is_polled_again() {
        let (mut shown, panes, now) = waiting_on_a_still_pane();
        let later = now + EVERY * 8;
        shown.tailed(drew(A_SELECTED_PANE), later);
        shown.reread(later);

        assert!(shown.tailed(read(A_SELECTED_PANE, &["something new"]), later));

        assert_eq!(panes.watches(), [A_SELECTED_PANE, "-"]);
        assert_eq!(shown.rereads_in(later), Some(EVERY));
    }

    /// A pane that draws nothing can still be read out of date: the band
    /// grows with the forest, and asks for as many rows as it has.
    #[test]
    fn a_still_pane_is_read_again_once_the_band_has_room_for_more_of_it() {
        let (mut shown, panes, now) = waiting_on_a_still_pane();
        let read_so_far = panes.reads().len();

        shown.room = tail::LINES + 7;

        assert_eq!(shown.rereads_in(now), Some(Duration::ZERO));
        shown.reread(now);
        assert_eq!(
            panes.reads()[read_so_far..],
            [format!("{A_SELECTED_PANE} {}", tail::LINES + 7)]
        );
    }

    #[test]
    fn a_pane_the_provider_stops_speaking_for_is_polled() {
        let (mut shown, panes, now) = waiting_on_a_still_pane();

        shown.tailed(
            Answer::Unwatched {
                pane: pane_key(A_SELECTED_PANE),
            },
            now,
        );

        for turn in 1..10 {
            assert_eq!(shown.rereads_in(now + EVERY * (turn - 1)), Some(EVERY));
            shown.reread(now + EVERY * turn);
            shown.tailed(read(A_SELECTED_PANE, &["what it says"]), now + EVERY * turn);
        }
        assert_eq!(panes.watches(), [A_SELECTED_PANE], "and not watched again");
    }

    /// herdr says each time any of a pane draws, the rows a crop leaves off
    /// among them.
    #[test]
    fn a_pane_changing_only_where_it_is_cropped_is_not_waited_on() {
        let (mut shown, panes) = shown_cropping_claude_code_over("claude");
        let now = an_instant();
        shown.tailed(read(A_SELECTED_PANE, &A_CLAUDE_CODE_SCREEN), now);
        let drawn = shown.tail.clone();

        for turn in 0..10 {
            let mut screen = A_CLAUDE_CODE_SCREEN.map(str::to_string);
            let last = screen.len() - 1;
            screen[last] = format!("{} {turn}", screen[last]);
            let screen: Vec<&str> = screen.iter().map(String::as_str).collect();
            shown.tailed(read(A_SELECTED_PANE, &screen), now);
            assert_eq!(shown.tail, drawn, "the change is where the crop cuts");
        }

        assert_eq!(panes.watches(), Vec::<String>::new());
    }

    /// A pane nobody could read is not known to be still, and its refusal
    /// comes off the band as soon as it can be read again.
    #[test]
    fn a_pane_that_cannot_be_read_stays_polled() {
        let refused = || Answer::Read {
            pane: pane_key(A_SELECTED_PANE),
            read: Err(RunFailure::not_installed("herdr", "no such file")),
        };
        let (mut shown, panes) = shown_asking(a_staffed_grove(6));

        for turn in 0..10 {
            let now = an_instant() + EVERY * turn;
            shown.reread(now);
            shown.tailed(refused(), now);
            assert_eq!(shown.rereads_in(now), Some(EVERY));
        }
        assert_eq!(panes.watches(), Vec::<String>::new());

        let (mut shown, panes, now) = waiting_on_a_still_pane();
        shown.tailed(refused(), now);
        assert_eq!(panes.watches(), [A_SELECTED_PANE, "-"]);
        assert_eq!(shown.rereads_in(now), Some(EVERY));
    }

    /// The provider is told before the next pane is asked for, so what it
    /// lets go of is never what it opened for that pane.
    #[test]
    fn hiding_the_band_or_moving_on_is_the_end_of_reading_its_pane() {
        let (mut shown, panes) = shown_asking(a_staffed_grove(6));
        shown.tailed(read(A_SELECTED_PANE, &["what it says"]), an_instant());
        let opened = panes.done_after().len();
        let reads = panes.reads().len();

        press(&mut shown, KeyCode::Char('t'));
        assert_eq!(panes.done_after()[opened..], [reads]);

        let (mut shown, panes) = shown_asking(a_staffed_grove(6));
        shown.tailed(read(A_SELECTED_PANE, &["what it says"]), an_instant());
        to_the_last_row(&mut shown);
        assert_eq!(panes.done_after().get(opened), Some(&reads));
        assert!(panes.reads().len() > reads, "the next pane was asked for");
    }

    /// The first read of a pane is news of it whatever the last pane showed,
    /// so two that show the same are each waited on after as many reads.
    #[test]
    fn a_pane_showing_what_the_last_one_did_is_not_taken_for_still() {
        let waited_on_after_leaving_one_that_says = |said: &str| {
            let (mut shown, panes) = shown_asking(a_staffed_grove(6));
            let mut now = an_instant();
            shown.tailed(read(A_SELECTED_PANE, &[said]), now);
            to_the_last_row(&mut shown);
            let asked = panes.reads().last().cloned().expect("a pane is asked for");
            let (pane, _) = asked.split_once(' ').expect("the pane, then the rows");
            (1..10).find(|_| {
                shown.reread(now);
                shown.tailed(read(pane, &["what this one says"]), now);
                now += EVERY;
                !panes.watches().is_empty()
            })
        };

        let after_another = waited_on_after_leaving_one_that_says("something else");
        assert!(after_another.is_some());
        assert_eq!(
            waited_on_after_leaving_one_that_says("what this one says"),
            after_another
        );
    }

    /// Word of a pane the band has left says nothing of the one it is on.
    #[test]
    fn moving_on_or_hiding_the_band_ends_the_watch() {
        let (mut shown, panes, now) = waiting_on_a_still_pane();
        press(&mut shown, KeyCode::Char('t'));
        assert_eq!(panes.watches(), [A_SELECTED_PANE, "-"]);
        assert_eq!(shown.rereads_in(now), None);

        let (mut shown, panes, now) = waiting_on_a_still_pane();
        to_the_last_row(&mut shown);
        assert_eq!(panes.watches(), [A_SELECTED_PANE, "-"]);
        let read_so_far = panes.reads();
        shown.tailed(drew(A_SELECTED_PANE), now);
        shown.reread(now);
        assert_eq!(panes.reads(), read_so_far);
    }

    /// A pane that has said nothing new since the last read is the common
    /// case four times a second, and it is not a change to the screen.
    #[test]
    fn an_answer_that_repeats_the_rows_on_the_band_changes_nothing() {
        let (mut shown, _) = shown_asking(a_staffed_grove(6));
        let answered = an_instant();
        assert!(shown.tailed(read(A_SELECTED_PANE, &["what it says"]), answered));
        shown.reread(answered + EVERY);

        let again = answered + EVERY * 2;
        assert!(
            !shown.tailed(read(A_SELECTED_PANE, &["what it says"]), again),
            "the same rows again are not a change"
        );
        assert_eq!(
            shown.rereads_in(again),
            Some(EVERY),
            "and the answer still arms the read after it"
        );
    }

    /// The answer to that read arms the next, so a pane the cursor rests on
    /// is read for as long as it rests there.
    #[test]
    fn every_answer_arms_the_read_after_it() {
        let (mut shown, panes) = shown_asking(a_staffed_grove(6));
        let answered = an_instant();
        shown.tailed(read(A_SELECTED_PANE, &["first"]), answered);
        shown.reread(answered + EVERY);
        let asked_twice = panes.reads();

        let again = answered + EVERY * 2;
        assert!(shown.tailed(read(A_SELECTED_PANE, &["second"]), again));
        shown.reread(again + EVERY);

        assert_eq!(panes.reads().len(), asked_twice.len() + 1);
        assert_eq!(
            shown.tail,
            Tail::Pane {
                pane: pane_key(A_SELECTED_PANE),
                lines: vec!["second".to_string()],
            }
        );
    }

    /// The largest whole number of milliseconds — the unit
    /// `tail_refresh_millis` is read in — that still lands inside the range
    /// an instant can hold, read off chrono's own last instant rather than
    /// quoted from its documentation. It shrinks as the clock advances,
    /// which is why the answer is checked where the add happens rather than
    /// bounded once at config load.
    fn millis_to_the_end_of_time(from: DateTime<Utc>) -> u64 {
        u64::try_from(
            (DateTime::<Utc>::MAX_UTC - from)
                .to_std()
                .expect("the end of time is after this instant")
                .as_millis(),
        )
        .expect("a gap an instant can hold counts in milliseconds a u64 holds")
    }

    #[test]
    fn a_config_that_would_not_load_is_said_at_the_foot() {
        let mut shown = shown(a_staffed_grove(6));

        assert!(
            shown.reloaded(Reloaded::Broken, an_instant()),
            "the foot has changed"
        );
        assert_eq!(shown.standing, [Notice::ConfigWouldNotReload]);
    }

    /// The sequence a reader who breaks their config and undoes the edit
    /// walks: the file is back to exactly what `bdi` is already working to,
    /// so nothing reloads — and the notice has to come off all the same. A
    /// foot that cleared it only on a config that *changed* would leave them
    /// with no edit that clears it but one changing the config to something
    /// they did not want.
    #[test]
    fn undoing_a_broken_edit_takes_the_notice_off_though_nothing_reloaded() {
        let mut shown = shown(a_staffed_grove(6));
        shown.reloaded(Reloaded::Broken, an_instant());

        assert!(
            shown.reloaded(Reloaded::Unchanged, an_instant()),
            "the foot has changed"
        );
        assert_eq!(shown.standing, []);
    }

    #[test]
    fn a_channel_that_stops_taking_reports_says_so_until_it_takes_one_again() {
        let mut shown = shown(a_staffed_grove(6));
        let why = "Too many open files (os error 24)".to_string();

        assert!(shown.taking(Some(why.clone())), "the foot has changed");
        assert_eq!(shown.standing, [Notice::ReportsNotTaken(why)]);
        assert!(shown.taking(None), "the foot has changed again");
        assert_eq!(shown.standing, []);
    }

    #[test]
    fn a_config_that_loads_again_takes_the_notice_off() {
        let mut shown = shown(a_staffed_grove(6));
        shown.reloaded(Reloaded::Broken, an_instant());

        assert!(
            shown.reloaded(Reloaded::Fresh(&the_config_in_force()), an_instant()),
            "the foot has changed"
        );
        assert_eq!(shown.standing, []);
    }

    /// A `[row]` edit is read where a `[theme]` edit is, and reaches both
    /// holders of the layout: the drawer's, through `Drawing`, and the
    /// forest's, which measures its identity widths over it. A forest left
    /// laid out to the old row would size a column of cells the row no
    /// longer draws.
    #[test]
    fn a_row_edit_lays_the_forest_out_again_to_the_new_cells() {
        let mut shown = shown(a_grove(6));
        assert!(shown.forest.lines().widths().of(&Cell::Id) > 0);
        let mut written = the_config_in_force();
        written.row = Layout {
            identity: vec![Cell::Glyph],
            ..Layout::default()
        };

        assert!(
            shown.reloaded(Reloaded::Fresh(&written), an_instant()),
            "the screen has changed"
        );

        assert_eq!(shown.drawing.layout, written.row);
        assert_eq!(shown.forest.lines().widths().of(&Cell::Id), 0);
    }

    /// The style `bdi`'s own sentence on the band is drawn in, off the
    /// screen's real draw rather than a palette handed a background: what
    /// this is about is the background that draw reaches the band with.
    fn the_bands_sentence_style(screen: &mut Screen<TestBackend>) -> Style {
        let Tail::Silent(sentence) = screen.shown.tail.clone() else {
            panic!(
                "a grove with no agents has nothing to tail: {:?}",
                screen.shown.tail
            );
        };
        screen
            .draw(Showing::Forest, an_instant())
            .expect("a draw into memory");
        let drawn = Painted::read(screen.terminal.backend().buffer());
        let runs: Vec<Run> = (0..drawn.rows().len())
            .flat_map(|y| drawn.row(y))
            .filter(|run| run.said.contains(sentence))
            .collect();
        let [run] = &runs[..] else {
            panic!("{sentence:?} is drawn once, not as {runs:?}");
        };
        run.style
    }

    /// A `[theme] background` written under a running `bdi` reaches the band,
    /// whose sentence is the one thing on the screen the background decides.
    /// `palette::voice` answers about a background handed to it; what this
    /// pins is that the one handed to it is the reload's, not the run's.
    #[test]
    fn a_background_written_under_a_running_bdi_reaches_the_band() {
        let mut screen = Screen {
            terminal: ManuallyDrop::new(
                Terminal::new(TestBackend::new(60, 12)).expect("a test backend"),
            ),
            shown: shown(a_grove(2)),
        };
        let dark = the_bands_sentence_style(&mut screen);
        assert!(
            dark.add_modifier.contains(Modifier::DIM),
            "the run opened on the dark background it was configured with: {dark:?}"
        );
        let mut written = the_config_in_force();
        written.theme.background = Background::Light;

        assert!(
            screen
                .shown
                .reloaded(Reloaded::Fresh(&written), an_instant()),
            "the screen has changed"
        );

        let light = the_bands_sentence_style(&mut screen);
        assert!(
            !light.add_modifier.contains(Modifier::DIM)
                && light.fg == palette::voice(Background::Light).fg,
            "and the band is drawn on the palette the reader has just declared: {light:?}"
        );
    }

    /// A `tail_refresh_millis` written under a running `bdi` takes at once:
    /// the due date the longer interval set is worked out again from the check
    /// that found the shorter one, so the reader does not wait out the
    /// interval they replaced.
    #[test]
    fn a_band_takes_the_interval_the_reader_writes_without_a_restart() {
        let (mut shown, _) = shown_asking_every(a_staffed_grove(6), Duration::from_secs(3600));
        shown.tailed(read(A_SELECTED_PANE, &["what it says"]), an_instant());
        assert_eq!(
            shown.rereads_in(an_instant()),
            Some(Duration::from_secs(3600))
        );
        let mut written = the_config_in_force();
        written.tui.tail_refresh_millis = 50;

        shown.reloaded(Reloaded::Fresh(&written), an_instant());

        assert_eq!(
            shown.rereads_in(an_instant()),
            Some(Duration::from_millis(50))
        );
    }

    /// A check that read nothing says nothing, which is what leaves the
    /// notice up between one check and the next: the file is still broken and
    /// nobody has written it since.
    #[test]
    fn a_check_that_read_nothing_leaves_the_foot_as_it_was() {
        let mut shown = shown(a_staffed_grove(6));
        shown.reloaded(Reloaded::Broken, an_instant());

        assert!(
            !shown.reloaded(Reloaded::Untouched, an_instant()),
            "nothing has changed"
        );
        assert_eq!(shown.standing, [Notice::ConfigWouldNotReload]);
    }

    /// Being told again what the foot already says is not a change. The loop
    /// draws on this, and a check every couple of seconds that always
    /// reported one would redraw the screen for ever.
    #[test]
    fn a_foot_told_again_what_it_already_says_has_not_changed() {
        let mut shown = shown(a_staffed_grove(6));

        assert!(
            !shown.reloaded(Reloaded::Unchanged, an_instant()),
            "nothing to take off"
        );
        shown.reloaded(Reloaded::Broken, an_instant());
        assert!(
            !shown.reloaded(Reloaded::Broken, an_instant()),
            "already said"
        );
        assert_eq!(shown.standing, [Notice::ConfigWouldNotReload]);
    }

    /// Nothing rechecks what was settled before the first collection — the
    /// socket is asked for once for the life of the run — so on a machine
    /// that sets no `$XDG_RUNTIME_DIR` it is true of every session there will
    /// ever be, and a foot that said it for ever would spend a row describing
    /// the ordinary way `bdi` runs there.
    #[test]
    fn a_notice_settled_at_startup_leaves_the_foot_after_a_minute() {
        let started = an_instant();
        let shown = shown_saying(a_snapshot(), vec![Notice::NoInboundChannel], started);

        assert_eq!(shown.says(started), [Notice::NoInboundChannel]);
        assert_eq!(
            shown.says(started + chrono::TimeDelta::seconds(59)),
            [Notice::NoInboundChannel],
            "still there for a reader who has only just looked back"
        );
        assert_eq!(shown.says(started + chrono::TimeDelta::seconds(60)), []);
    }

    /// The retirement is a deadline the loop sleeps to, so the foot loses the
    /// notice on a frame nothing else asked for. One lost on the reader's
    /// next keystroke instead would stay for as long as they kept their hands
    /// still, which on a screen nothing else is changing is the whole run.
    #[test]
    fn the_frame_holds_only_as_long_as_a_notice_settled_at_startup_does() {
        let started = an_instant();
        let shown = shown_saying(a_snapshot(), vec![Notice::NoInboundChannel], started);

        assert_eq!(shown.holds_for(started), Some(Duration::from_secs(60)));
        assert_eq!(
            shown.holds_for(started + chrono::TimeDelta::seconds(60)),
            None,
            "retired on the instant, so nothing is left to falsify"
        );
        assert_eq!(
            shown.holds_for(started + chrono::TimeDelta::hours(3)),
            None,
            "and retired long since"
        );
    }

    /// The clock reaches what was settled before the first collection and
    /// nothing else. A config that will not reload is looked at every couple
    /// of seconds and comes off the foot when the file mends, so it is still
    /// said hours after the startup notices have gone — and it joins them
    /// underneath rather than in front, which is the order the foot gives
    /// them up in.
    #[test]
    fn a_config_that_will_not_reload_outlasts_the_notices_settled_at_startup() {
        let started = an_instant();
        let mut shown = shown_saying(a_snapshot(), vec![Notice::NoInboundChannel], started);
        let broke = started + chrono::TimeDelta::seconds(30);
        let hours_later = started + chrono::TimeDelta::hours(3);

        shown.reloaded(Reloaded::Broken, broke);
        assert_eq!(
            shown.says(broke),
            [Notice::NoInboundChannel, Notice::ConfigWouldNotReload]
        );
        assert_eq!(shown.says(hours_later), [Notice::ConfigWouldNotReload]);

        shown.reloaded(Reloaded::Fresh(&the_config_in_force()), hours_later);
        assert_eq!(shown.says(hours_later), []);
    }

    /// A run that found everything it looked for has no retirement to wake
    /// for, so the deadline is not a wakeup every run pays for.
    #[test]
    fn a_run_with_nothing_settled_at_startup_has_no_retirement_to_wake_for() {
        assert_eq!(shown(a_snapshot()).holds_for(an_instant()), None);
    }

    /// The gap `tail_refresh_millis` can be given and still be waited out.
    /// One millisecond more is the test below, and the two of them are what
    /// pin the answer to the bound rather than to somewhere past it.
    #[test]
    fn a_band_whose_interval_reaches_the_end_of_time_still_rereads() {
        let every = Duration::from_millis(millis_to_the_end_of_time(an_instant()));
        let (mut shown, _) = shown_asking_every(a_staffed_grove(6), every);

        shown.tailed(read(A_SELECTED_PANE, &["what it says"]), an_instant());

        assert_eq!(shown.rereads_in(an_instant()), Some(every));
    }

    /// A `tail_refresh_millis` past what an instant can hold is a gap
    /// nothing waits out, rather than a panic on the first answer the
    /// provider gives. Nothing is what this already says for a band with no
    /// pane on it, so the answer is one the caller can already meet.
    #[test]
    fn a_band_whose_interval_outruns_time_rereads_no_more() {
        let every = Duration::from_millis(millis_to_the_end_of_time(an_instant()) + 1);
        let (mut shown, panes) = shown_asking_every(a_staffed_grove(6), every);

        shown.tailed(read(A_SELECTED_PANE, &["what it says"]), an_instant());
        let asked_once = panes.reads();

        assert_eq!(shown.rereads_in(an_instant()), None);
        shown.reread(an_instant() + EVERY * 10);

        assert_eq!(panes.reads(), asked_once);
    }

    /// A row with no pane has nothing to read again, so the band sets no
    /// deadline and the loop is not woken for it.
    #[test]
    fn a_band_with_no_pane_is_never_due_to_read_one() {
        let (mut shown, panes) = shown_asking(a_grove(6));

        assert_eq!(shown.rereads_in(an_instant()), None);
        shown.reread(an_instant() + EVERY * 10);

        assert!(panes.reads().is_empty());
    }

    /// The selection leaving the pane disarms the read that was due for it:
    /// the pane it lands on is asked for at once, and that answer is what
    /// arms the next.
    #[test]
    fn leaving_the_pane_for_another_disarms_the_read_that_was_due_for_it() {
        let (mut shown, panes) = shown_asking(a_staffed_grove(6));
        let answered = an_instant();
        shown.tailed(read(A_SELECTED_PANE, &["what it says"]), answered);
        assert_eq!(shown.rereads_in(answered), Some(EVERY));

        shown.apply(Action::Move(Motion::NextRow));
        let Tail::Reading { pane: landed_on } = shown.tail.clone() else {
            panic!("the row below is another agent's pane: {:?}", shown.tail);
        };
        assert_ne!(landed_on, pane_key(A_SELECTED_PANE));

        assert_eq!(
            panes.reads().last(),
            Some(&format!("{} {}", landed_on.id, tail::LINES)),
            "the pane landed on is asked for at once"
        );
        assert_eq!(
            shown.rereads_in(answered),
            None,
            "and nothing is due while that read is out"
        );
        let asked = panes.reads();
        shown.reread(answered + EVERY);
        assert_eq!(
            panes.reads(),
            asked,
            "the first pane's interval coming round asks for nothing"
        );
    }

    /// The read the answer above asked for lands where the cursor is resting,
    /// so a tail that falls behind catches up rather than stopping.
    #[test]
    fn the_tail_catches_up_once_the_cursor_rests() {
        let (mut shown, _) = shown_asking(a_staffed_grove(6));
        to_the_last_row(&mut shown);
        let resting_on = match &shown.tail {
            Tail::Reading { pane } => pane.clone(),
            other => panic!("the band is still waiting on a pane: {other:?}"),
        };

        shown.tailed(
            read(A_SELECTED_PANE, &["about the pane left behind"]),
            an_instant(),
        );
        assert!(shown.tailed(
            read(&resting_on.id, &["about the pane rested on"]),
            an_instant()
        ));

        assert_eq!(
            shown.tail,
            Tail::Pane {
                pane: resting_on,
                lines: vec!["about the pane rested on".to_string()],
            }
        );
    }

    /// `⏎` asks for the pane and nothing on this screen changes for it:
    /// what changes is which terminal pane is in front of the reader.
    #[test]
    fn enter_asks_for_the_pane_and_draws_nothing() {
        let (mut shown, panes) = shown_asking(a_staffed_grove(6));

        assert!(!shown.apply(Action::Focus));

        assert_eq!(panes.focuses(), [A_SELECTED_PANE]);
    }

    /// The tail is read again four times a second, and a terminal no pane
    /// shows still reads, so a refusal said there would be gone before the
    /// reader saw it.
    #[test]
    fn a_pane_that_will_not_come_to_the_front_says_so_until_the_next_key() {
        let (mut shown, _) = shown_asking(a_staffed_grove(6));
        shown.tailed(read(A_SELECTED_PANE, &["one"]), an_instant());
        press(&mut shown, KeyCode::Char('f'));

        assert!(shown.tailed(refused(A_SELECTED_PANE), an_instant()));
        shown.tailed(read(A_SELECTED_PANE, &["two"]), an_instant());

        assert_eq!(
            shown.said,
            Some(Said::NotFocused {
                pane: pane_key(A_SELECTED_PANE),
                why: a_refusal(),
            })
        );
        assert_eq!(
            shown.tail,
            Tail::Pane {
                pane: pane_key(A_SELECTED_PANE),
                lines: vec!["two".to_string()],
            }
        );
        assert!(shown.pressed());
        assert_eq!(shown.said, None);
    }

    #[test]
    fn a_pane_that_came_to_the_front_says_nothing() {
        let (mut shown, _) = shown_asking(a_staffed_grove(6));

        assert!(!shown.tailed(
            Answer::Focused {
                pane: pane_key(A_SELECTED_PANE),
                focused: Ok(()),
            },
            an_instant()
        ));

        assert_eq!(shown.said, None);
    }

    /// The reader may have moved on before the provider answers, so what is
    /// said names the pane they asked for.
    #[test]
    fn a_focus_refused_for_a_pane_the_reader_has_left_names_that_pane() {
        let (mut shown, _) = shown_asking(a_staffed_grove(6));
        assert!(shown.apply(Action::Move(Motion::NextRow)));
        let was = shown.tail.clone();

        assert!(shown.tailed(refused(A_SELECTED_PANE), an_instant()));

        assert_eq!(shown.tail, was);
        assert!(matches!(
            &shown.said,
            Some(Said::NotFocused { pane, .. }) if *pane == pane_key(A_SELECTED_PANE)
        ));
    }

    /// The provider can take seconds to refuse, and the reader may have had an
    /// answer to a later press by then.
    #[test]
    fn a_late_refusal_leaves_the_answer_to_a_later_press_on_the_foot() {
        let (mut shown, _) = shown_asking(a_staffed_grove(6));
        press(&mut shown, KeyCode::Char('f'));
        let not_written = Said::NotWritten {
            bead: bead("grove", "grv-1"),
            write: Write::Close,
            why: "bd would not".to_string(),
        };
        shown.said = Some(not_written.clone());

        assert!(!shown.tailed(refused(A_SELECTED_PANE), an_instant()));

        assert_eq!(shown.said, Some(not_written));
    }

    #[test]
    fn a_second_refusal_takes_the_foot_from_the_first() {
        let (mut shown, _) = shown_asking(a_staffed_grove(6));
        shown.tailed(refused("w:p1"), an_instant());

        assert!(shown.tailed(refused("w:p2"), an_instant()));

        assert!(matches!(
            &shown.said,
            Some(Said::NotFocused { pane, .. }) if *pane == pane_key("w:p2")
        ));
    }

    #[test]
    fn a_late_refusal_takes_the_foot_from_what_no_press_asked_for() {
        let (mut shown, _) = shown_asking(a_staffed_grove(6));
        press(&mut shown, KeyCode::Char('f'));
        shown.said = Some(Said::CommentsNotRead(bead("grove", "grv-1")));

        assert!(shown.tailed(refused(A_SELECTED_PANE), an_instant()));

        assert!(matches!(shown.said, Some(Said::NotFocused { .. })));
    }

    /// What the terminal was handed for its clipboard, byte for byte.
    #[derive(Clone, Default)]
    struct Clipboard(Arc<Mutex<Vec<u8>>>);

    impl Clipboard {
        fn written(&self) -> Vec<u8> {
            self.0.lock().expect("no test panics holding this").clone()
        }
    }

    impl io::Write for Clipboard {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .expect("no test panics holding this")
                .extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The same, with what was written to the terminal's clipboard kept
    /// beside it.
    fn shown_copying(snapshot: Snapshot) -> (Shown, Clipboard) {
        let clipboard = Clipboard::default();
        (
            Shown::of(
                snapshot,
                Box::new(Asking::default()),
                Box::new(clipboard.clone()),
                Box::new(Writing::default()),
                Box::new(Opening::default()),
                Box::new(Asked::default()),
                Vec::new(),
                drawing(),
                nothing_said(),
                an_instant(),
                Box::new(Unfetched),
            ),
            clipboard,
        )
    }

    /// The text one OSC 52 sequence carries, where the bytes are exactly one
    /// such sequence and nothing else. Decoded rather than matched, so the
    /// test says what the terminal will paste and not what `bdi` wrote.
    fn on_the_clipboard(written: &[u8]) -> String {
        let payload = written
            .strip_prefix(b"\x1b]52;c;")
            .and_then(|rest| rest.strip_suffix(b"\x07"))
            .unwrap_or_else(|| panic!("not one OSC 52 sequence and nothing else: {written:?}"));
        String::from_utf8(BASE64_STANDARD.decode(payload).expect("base64")).expect("utf-8")
    }

    /// `y` on a bead row puts that bead's id — the id alone, exactly as `bd`
    /// takes it — on the terminal's clipboard, and writes nothing else.
    #[test]
    fn y_on_a_bead_row_puts_its_id_on_the_clipboard_and_nothing_else() {
        let (mut shown, clipboard) = shown_copying(a_grove(6));
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1")));

        press(&mut shown, KeyCode::Char('y'));

        assert_eq!(on_the_clipboard(&clipboard.written()), "grv-1");
    }

    /// A project line and a group's line name no bead, so there is nothing
    /// to copy and nothing has gone wrong — the same as Enter there.
    #[test]
    fn y_on_a_row_that_is_not_a_bead_writes_nothing() {
        let (mut shown, clipboard) = shown_copying(a_hidden_grove_above_a_shown_tree());
        shown.apply(Action::Move(Motion::FirstRow));
        assert_eq!(cursor(&shown), None, "a project's line names no bead");

        assert!(!shown.apply(Action::CopyId));

        assert_eq!(clipboard.written(), b"");
    }

    /// A hidden tree's row names its root, so `y` there copies that id.
    #[test]
    fn y_on_a_hidden_trees_row_copies_its_root() {
        let (mut shown, clipboard) = shown_copying(a_hidden_grove_above_a_shown_tree());
        select_hidden_tree(&mut shown);

        press(&mut shown, KeyCode::Char('y'));

        assert_eq!(on_the_clipboard(&clipboard.written()), "grv-1");
    }

    // ---- searching for a bead by id ---------------------------------------

    /// Type an id into the prompt and ask for it.
    fn search_for(shown: &mut Shown, id: &str) {
        press(shown, KeyCode::Char('/'));
        for glyph in id.chars() {
            shown.typing(Typing::Edit(Edit::Character(glyph)));
        }
        shown.typing(Typing::Sought);
    }

    /// Hand the prompt one key, heard first as the loop hears every press.
    fn at_prompt(shown: &mut Shown, typing: Typing) -> bool {
        shown.pressed();
        shown.typing(typing)
    }

    /// Type into the prompt a key at a time.
    fn type_into_prompt(shown: &mut Shown, text: &str) {
        for glyph in text.chars() {
            at_prompt(shown, Typing::Edit(Edit::Character(glyph)));
        }
    }

    /// A grove whose root rests shut over every bead in it, with the
    /// selection on the root.
    fn a_shut_grove() -> Shown {
        let mut shown = shown(a_grove(6));
        press(&mut shown, KeyCode::Char(' '));
        assert!(!forest_band(&mut shown, 60, 24)
            .iter()
            .any(|row| row.contains("grv-1.1")));
        shown
    }

    /// Each keystroke moves the selection onto the first match for what has
    /// been typed so far, before Enter is pressed.
    #[test]
    fn typing_moves_the_selection_onto_the_first_match_so_far() {
        let mut shown = shown(a_grove(6));
        press(&mut shown, KeyCode::Char('/'));

        type_into_prompt(&mut shown, "grv-1.");
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.1")));

        type_into_prompt(&mut shown, "4");
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.4")));
    }

    /// A paste goes into the prompt whole and is searched for once, landing
    /// the selection on what the whole of it matches.
    #[test]
    fn a_paste_is_searched_for_whole() {
        let mut shown = shown(a_grove(6));
        press(&mut shown, KeyCode::Char('/'));

        assert!(shown.pasted("grv-1.4"));

        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.4")));
        assert_eq!(foot_of(&mut shown, 80, 24).trim_end(), "/grv-1.4");
    }

    /// A line copied from a terminal usually carries its line break. The
    /// prompt is one line and no id has a break in it, so what is searched
    /// for is the paste without it.
    #[test]
    fn a_paste_leaves_its_line_break_out_of_the_prompt() {
        let mut shown = shown(a_grove(6));
        press(&mut shown, KeyCode::Char('/'));

        shown.pasted("grv-1.4\n");

        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.4")));
        assert_eq!(foot_of(&mut shown, 80, 24).trim_end(), "/grv-1.4");
    }

    #[test]
    fn typing_counts_from_where_the_selection_stood_when_the_prompt_went_up() {
        let mut shown = shown(a_grove(6));
        for _ in 0..3 {
            press(&mut shown, KeyCode::Char('j'));
        }
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.3")));
        press(&mut shown, KeyCode::Char('/'));

        type_into_prompt(&mut shown, "grv-1.");

        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.4")));
    }

    #[test]
    fn control_g_and_control_t_step_through_the_matches_while_typing() {
        let mut shown = shown(a_grove(6));
        press(&mut shown, KeyCode::Char('/'));
        type_into_prompt(&mut shown, "grv-1.");

        assert!(at_prompt(&mut shown, Typing::NextMatch));
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.2")));
        assert!(at_prompt(&mut shown, Typing::NextMatch));
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.3")));
        assert!(at_prompt(&mut shown, Typing::PreviousMatch));
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.2")));
        assert_eq!(
            foot_of(&mut shown, 80, 24).trim_end(),
            "/grv-1.",
            "the prompt went down"
        );
    }

    /// Enter leaves the selection on the match it stood on and says which of
    /// how many it is, now the prompt has given the foot back.
    #[test]
    fn enter_leaves_the_selection_on_the_match_and_says_which_of_how_many() {
        let mut shown = shown(a_grove(6));
        press(&mut shown, KeyCode::Char('/'));
        type_into_prompt(&mut shown, "grv-1.");
        at_prompt(&mut shown, Typing::NextMatch);

        assert!(at_prompt(&mut shown, Typing::Sought));

        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.2")));
        assert!(
            foot_of(&mut shown, 80, 24).contains("grove · grv-1.2 · match 2 of 6"),
            "{:?}",
            foot_of(&mut shown, 80, 24)
        );
    }

    /// Rubbing the prompt out to nothing asks for nothing, so the forest goes
    /// back to where the prompt went up.
    #[test]
    fn rubbing_the_prompt_out_goes_back_to_where_it_went_up() {
        let mut shown = a_shut_grove();
        let was = forest_band(&mut shown, 60, 24);
        press(&mut shown, KeyCode::Char('/'));
        type_into_prompt(&mut shown, "g");
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.1")));

        assert!(at_prompt(&mut shown, Typing::Edit(Edit::RubOut)));

        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1")));
        assert_eq!(forest_band(&mut shown, 60, 24), was);
    }

    /// The prompt takes the foot for as long as it is up, and what the reader
    /// types appears in it behind the key they opened it with — which is how
    /// every terminal they have searched in draws one.
    #[test]
    fn the_prompt_draws_what_the_reader_has_typed_into_it() {
        let mut shown = shown(a_grove(6));

        press(&mut shown, KeyCode::Char('/'));
        assert_eq!(foot_of(&mut shown, 80, 24).trim_end(), "/");

        for glyph in "grv-1.3".chars() {
            shown.typing(Typing::Edit(Edit::Character(glyph)));
        }

        assert_eq!(foot_of(&mut shown, 80, 24).trim_end(), "/grv-1.3");
    }

    /// An edit in the middle of the query is searched afresh, as a keystroke
    /// at its end is, and a move of the cursor alone searches nothing.
    #[test]
    fn an_edit_at_the_cursor_is_searched_and_a_move_is_not() {
        let mut shown = shown(a_grove(6));
        press(&mut shown, KeyCode::Char('/'));
        type_into_prompt(&mut shown, "rv-1.3x");
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1")));

        assert!(at_prompt(&mut shown, Typing::Edit(Edit::Back)));
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1")));

        assert!(at_prompt(&mut shown, Typing::Edit(Edit::Delete)));
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.3")));
        assert_eq!(foot_of(&mut shown, 80, 24).trim_end(), "/rv-1.3");
    }

    /// A move leaves the selection where a step through the matches put it,
    /// which it would not if it searched again from where `/` found it.
    #[test]
    fn moving_the_cursor_leaves_the_selection_on_the_match_stepped_to() {
        let mut shown = shown(a_grove(6));
        press(&mut shown, KeyCode::Char('/'));
        type_into_prompt(&mut shown, "grv-1.");
        at_prompt(&mut shown, Typing::NextMatch);
        let stepped_to = cursor(&shown).cloned();
        assert_ne!(stepped_to.as_ref(), Some(&bead("grove", "grv-1.1")));

        assert!(at_prompt(&mut shown, Typing::Edit(Edit::Start)));
        assert_eq!(cursor(&shown).cloned(), stepped_to);
    }

    /// A key that neither changes the query nor moves the cursor asks for no
    /// frame.
    #[test]
    fn an_edit_that_does_nothing_asks_for_no_frame() {
        let mut shown = shown(a_grove(6));
        press(&mut shown, KeyCode::Char('/'));
        type_into_prompt(&mut shown, "grv");

        assert!(!at_prompt(&mut shown, Typing::Edit(Edit::End)));
        assert!(!at_prompt(&mut shown, Typing::Edit(Edit::DeleteToEnd)));
    }

    /// The selection moves onto the bead and the foot names it whole, even
    /// where it was the only match.
    ///
    /// The row cannot say it: the id drawn there is the *shortened* one, and
    /// the reader typed a fragment rather than a name, so what they landed on
    /// is exactly what they cannot read off the screen.
    #[test]
    fn a_search_moves_the_selection_onto_the_bead_and_names_it_whole() {
        let mut shown = shown(a_grove(6));
        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1")));

        search_for(&mut shown, "grv-1.3");

        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.3")));
        assert!(
            foot_of(&mut shown, 80, 24).contains("grove · grv-1.3 · the only match"),
            "{:?}",
            foot_of(&mut shown, 80, 24)
        );
    }

    /// A search matching more than one bead says which of them the reader is
    /// on and how many there are. No row can say the second half, and the
    /// count is the whole reason a search that lands still speaks up.
    #[test]
    fn a_search_matching_several_beads_says_which_one_of_how_many() {
        let mut shown = shown(a_grove(6));

        search_for(&mut shown, "grv-1.");

        assert!(
            foot_of(&mut shown, 80, 24).contains("grove · grv-1.1 · match 1 of 6"),
            "{:?}",
            foot_of(&mut shown, 80, 24)
        );
    }

    /// `n` walks on to the next one, and the count walks with it.
    #[test]
    fn n_steps_to_the_next_match_and_the_foot_counts_along() {
        let mut shown = shown(a_grove(6));
        search_for(&mut shown, "grv-1.");

        press(&mut shown, KeyCode::Char('n'));

        assert_eq!(cursor(&shown), Some(&bead("grove", "grv-1.2")));
        assert!(
            foot_of(&mut shown, 80, 24).contains("grove · grv-1.2 · match 2 of 6"),
            "{:?}",
            foot_of(&mut shown, 80, 24)
        );
    }

    /// `n` before anything has been searched for has nothing to step through.
    /// Nothing has gone wrong, so nothing is said and nothing moves — the
    /// same answer `f` gives a row with no pane behind it.
    #[test]
    fn n_before_a_search_says_nothing_and_moves_nothing() {
        let mut shown = shown(a_grove(6));
        let was = cursor(&shown).cloned();

        press(&mut shown, KeyCode::Char('n'));

        assert_eq!(cursor(&shown).cloned(), was);
        assert_eq!(foot_of(&mut shown, 80, 24).trim_end(), key_row());
    }

    /// Text no tracker read holds says so, and says it as what `bdi` has read
    /// rather than as what exists — a tracker that refused holds beads no
    /// read has seen. The selection is left exactly where it was.
    #[test]
    fn text_no_tracker_read_holds_is_said_at_the_foot_and_moves_nothing() {
        let mut shown = shown(a_grove(6));
        press(&mut shown, KeyCode::Char('j'));
        let was = cursor(&shown).cloned();

        search_for(&mut shown, "grv-404");

        assert_eq!(cursor(&shown).cloned(), was);
        assert!(
            foot_of(&mut shown, 80, 24).contains("nothing matches \"grv-404\""),
            "{:?}",
            foot_of(&mut shown, 80, 24)
        );
    }

    /// The bead's own rule: Esc leaves the prompt with the selection where it
    /// was, whatever was typed into it.
    #[test]
    fn esc_leaves_the_prompt_with_the_selection_where_it_was() {
        let mut shown = shown(a_grove(6));
        press(&mut shown, KeyCode::Char('j'));
        let was = cursor(&shown).cloned();

        press(&mut shown, KeyCode::Char('/'));
        for glyph in "grv-1.3".chars() {
            shown.typing(Typing::Edit(Edit::Character(glyph)));
        }
        assert!(shown.typing(Typing::Abandoned));

        assert_eq!(cursor(&shown).cloned(), was);
        assert_eq!(
            foot_of(&mut shown, 80, 24).trim_end(),
            key_row(),
            "a prompt nobody asked anything of answered anyway"
        );
    }

    /// Enter on an empty prompt asks nothing and answers nothing. The reader
    /// opened the prompt and changed their mind, and an answer about the
    /// empty id would be an answer to a question nobody put.
    #[test]
    fn enter_on_an_empty_prompt_says_nothing_and_moves_nothing() {
        let mut shown = shown(a_grove(6));
        let was = cursor(&shown).cloned();

        search_for(&mut shown, "");

        assert_eq!(cursor(&shown).cloned(), was);
        assert_eq!(foot_of(&mut shown, 80, 24).trim_end(), key_row());
    }

    /// A rule the reader puts in force accounts for a screen they asked for,
    /// so it stands at the foot until they put it back. The rule the forest
    /// starts under is the screen they pressed nothing to get and is named
    /// nowhere.
    #[test]
    fn s_puts_the_rule_it_left_the_forest_under_on_the_foot() {
        let mut shown = shown(a_grove(6));
        let first = phrase::spine(Spine::default().next());

        press(&mut shown, KeyCode::Char('S'));
        assert!(
            foot_of(&mut shown, 100, 24).contains(first),
            "{:?}",
            foot_of(&mut shown, 100, 24)
        );

        for _ in 1..Spine::EVERY.len() {
            press(&mut shown, KeyCode::Char('S'));
        }
        assert_eq!(foot_of(&mut shown, 100, 24).trim_end(), key_row());
    }

    /// The same grove read from two projects, so a screen holding it has a
    /// line per project for whatever a key put behind one.
    fn two_groves(filter: Filter) -> Snapshot {
        let grove = a_grove(3).trees[0].clone();
        let mut copse = (*grove).clone();
        copse.project = "copse".to_string();
        for bead in &mut copse.beads {
            bead.project = "copse".to_string();
        }
        let both = vec![grove, Arc::new(copse)];

        let mut snapshot = Snapshot {
            collected: both,
            projects: vec!["grove".to_string(), "copse".to_string()],
            ..a_snapshot_of(Vec::new())
        };
        snapshot.refilter(filter);
        snapshot
    }

    /// The rows of a line over roots the filter put behind it.
    fn lines_holding_roots_back(shown: &mut Shown) -> Vec<String> {
        let rows = forest_band(shown, 100, 24);
        shown
            .forest
            .lines()
            .iter()
            .enumerate()
            .filter(|(_, line)| {
                matches!(&line.content, Content::Group(group)
                    if group.kind == GroupKind::HiddenTrees)
            })
            .map(|(at, _)| rows[at].trim_end().to_string())
            .collect()
    }

    /// Only what is so of one project goes on that project's lines. The key
    /// that puts a focused forest back acts on the whole screen, so the foot
    /// offers it once, with the fact that the forest is focused, rather than
    /// every project's line offering it again.
    #[test]
    fn a_focused_forest_is_said_once_at_the_foot_and_not_on_every_project() {
        let mut shown = shown(two_groves(Filter::All));
        shown
            .forest
            .focus_when_drawn(vec![bead("grove", "grv-1.1")]);

        assert_eq!(lines_holding_roots_back(&mut shown), Vec::<String>::new());
        let foot = foot_of(&mut shown, 100, 24);
        assert!(foot.contains("F whole forest"), "{foot:?}");
        assert!(foot.contains("showing focused beads"), "{foot:?}");

        press(&mut shown, KeyCode::Char('F'));

        assert_eq!(foot_of(&mut shown, 100, 24).trim_end(), key_row());
    }

    /// The row at the foot of a frame of this screen, as drawn.
    fn foot_of(shown: &mut Shown, width: u16, height: u16) -> String {
        painted(
            &mut shown.forest,
            &shown.tail,
            TailBand::Shown,
            Over::Nothing,
            Pressed {
                said: shown.said.as_ref(),
                prompt: shown.sought.as_ref().map(|prompt| &prompt.query),
            },
            &[],
            &[],
            width,
            height,
        )
        .rows()
        .pop()
        .expect("a screen with rows on it")
    }

    /// A grove on a machine whose herdr will not answer, which is a notice on
    /// every frame and forty-one of the foot's columns.
    fn a_grove_with_no_herdr(beads: usize) -> Snapshot {
        Snapshot {
            agents: a_provider(ProviderState::NotAnswering),
            ..a_grove(beads)
        }
    }

    /// The bead this was written for. The window holds four fifths of the
    /// screen and its title no longer names the way out, so a notice that
    /// took the whole row away left nothing on screen saying how to leave.
    /// A machine with no herdr raises that notice on every frame rather than
    /// in a corner, and at this width it leaves no room for every key.
    #[test]
    fn the_windows_row_keeps_the_way_out_beside_a_notice() {
        let mut shown = shown(a_grove_with_no_herdr(6));
        assert!(shown.apply(Action::ShowBead));

        let foot = bead_view(&mut shown, 67, 24)
            .pop()
            .expect("a screen with rows on it");

        assert!(foot.contains("no herdr session"), "{foot:?}");
        assert!(foot.trim_end().ends_with("Esc back   ? keys"), "{foot:?}");
    }

    /// The forest's row keeps the rule it was written under, which is still
    /// right where it was written: a reader there is held nowhere and can
    /// look, so a key they can rediscover costs them less than a fact they
    /// never learn.
    #[test]
    fn the_forests_row_still_goes_whole_beside_a_notice() {
        let mut shown = shown(a_grove_with_no_herdr(6));

        let foot = foot_of(&mut shown, 67, 24);

        assert_eq!(
            foot.trim_end(),
            "\u{26a0} no herdr session \u{b7} agents are not shown"
        );
    }

    /// Nothing else on the screen changes for a copy, so the foot is where a
    /// reader learns the key fired — and which id it took, on a row whose id
    /// may be abbreviated.
    #[test]
    fn after_y_the_foot_says_which_id_was_copied() {
        let (mut shown, _) = shown_copying(a_grove(6));

        assert!(shown.apply(Action::CopyId), "the foot has changed");

        assert!(
            foot_of(&mut shown, 80, 24).contains("copied grv-1"),
            "{:?}",
            foot_of(&mut shown, 80, 24)
        );
    }

    /// The reader's next press takes it off, whatever the press turns out to
    /// mean: it was feedback on a keystroke, not a fact about the screen. The
    /// screen has changed for that alone, so the press is one to redraw on.
    #[test]
    fn the_readers_next_press_takes_the_copied_id_off_the_foot() {
        let (mut shown, _) = shown_copying(a_grove(6));
        shown.apply(Action::CopyId);

        assert!(shown.pressed(), "the foot has changed");

        assert!(!foot_of(&mut shown, 80, 24).contains("copied"));
    }

    /// With nothing on the foot to take off, a press changes nothing here,
    /// so a key bound to nothing goes on costing no redraw.
    #[test]
    fn a_press_with_nothing_copied_changes_nothing() {
        assert!(!shown(a_grove(6)).pressed());
    }

    /// What happens behind the reader's back is not the reader's next
    /// action: a collection landing a moment after `y` would otherwise take
    /// the feedback off before anyone had read it.
    #[test]
    fn a_collection_landing_leaves_the_copied_id_on_the_foot() {
        let (mut shown, _) = shown_copying(a_grove(6));
        shown.apply(Action::CopyId);

        shown.collected(a_grove(6));

        assert!(foot_of(&mut shown, 80, 24).contains("copied grv-1"));
    }

    /// A terminal that will not take the write.
    struct Refusing;

    impl io::Write for Refusing {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(io::ErrorKind::BrokenPipe))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A foot that said *copied* over a write that never reached the terminal
    /// would be the one line on the screen that was untrue.
    #[test]
    fn a_write_the_terminal_refused_is_not_reported_as_copied() {
        let mut shown = Shown::of(
            a_grove(6),
            Box::new(Asking::default()),
            Box::new(Refusing),
            Box::new(Writing::default()),
            Box::new(Opening::default()),
            Box::new(Asked::default()),
            Vec::new(),
            drawing(),
            nothing_said(),
            an_instant(),
            Box::new(Unfetched),
        );

        assert!(!shown.apply(Action::CopyId));

        assert!(!foot_of(&mut shown, 80, 24).contains("copied"));
    }

    /// A tall screen over a short tree: the tail takes half the screen
    /// rather than leaving the rows between the two blank, and the pane's
    /// newest line sits on the row above the keys.
    #[test]
    fn a_short_tree_on_a_tall_screen_gives_the_tail_half_of_it() {
        let mut forest = an_open_grove(3);
        let said: Vec<String> = (1..=30).map(|n| format!("line {n}")).collect();
        let tail = Tail::Pane {
            pane: pane_key("w:p1"),
            lines: said,
        };

        let rows = screen_of(&mut forest, &tail, 40, 40, Over::Nothing).rows();

        assert!(
            rows[19].contains("w:p1"),
            "the rule and the pane under it take twenty rows of forty: {rows:?}"
        );
        assert!(rows[20].starts_with("  line 12 "), "{rows:?}");
        assert!(rows[38].starts_with("  line 30 "), "{rows:?}");
        assert!(rows[39].contains("q quit"));
    }

    #[test]
    fn a_frame_puts_the_tail_in_the_band_reserved_for_it() {
        let mut forest = an_open_grove(30);
        let tail = Tail::Pane {
            pane: pane_key("w:p1"),
            lines: vec!["rebuilt .#larkspur".to_string()],
        };

        let rows = screen_of(&mut forest, &tail, 40, 12, Over::Nothing).rows();
        let bands = draw::regions(
            Rect::new(0, 0, 40, 12),
            forest.lines().len(),
            TailBand::Shown,
        );

        assert!(
            rows[bands.tail.y as usize].contains("w:p1"),
            "the rule naming the pane opens the tail's band: {rows:?}"
        );
        assert!(
            rows[(bands.keys.y - 1) as usize].starts_with("  rebuilt .#larkspur"),
            "the pane's newest line sits on the band's last row: {rows:?}"
        );
        assert!(
            rows[bands.tail.y as usize - 1].contains("a bead in the grove"),
            "the row above the tail is still the forest's"
        );
        assert!(rows[bands.keys.y as usize].contains("q quit"));
    }

    /// What the fixture below leaves with once its panic has come back to it.
    const THE_PANIC_CAME_BACK: i32 = 17;

    /// A panic once the terminal has gone runs `bdi`'s panic hook, and every
    /// write that hook makes fails. The panic still comes back rather than
    /// aborting `bdi`. The fixture runs in a process of its own, since a
    /// panic hook and the standard streams belong to the whole process.
    #[test]
    fn a_panic_once_the_terminal_has_gone_does_not_abort() {
        let ran = Command::new(std::env::current_exe().expect("this binary has a path"))
            .args([
                "--exact",
                "--ignored",
                "--nocapture",
                "tui::screen::tests::panicking_once_the_terminal_has_gone",
            ])
            .output()
            .expect("this binary runs");

        assert_eq!(
            ran.status.code(),
            Some(THE_PANIC_CAME_BACK),
            "the panic did not come back: {}",
            ran.status
        );
    }

    #[test]
    #[ignore = "the subject of a_panic_once_the_terminal_has_gone_does_not_abort, which runs it"]
    fn panicking_once_the_terminal_has_gone() {
        let (reader, gone) = std::io::pipe().expect("a pipe is ours to open");
        drop(reader);
        for stream in [libc::STDOUT_FILENO, libc::STDERR_FILENO] {
            assert_ne!(unsafe { libc::dup2(gone.as_raw_fd(), stream) }, -1);
        }
        put_the_terminal_back_on_a_panic();

        let panicked = std::panic::catch_unwind(|| panic!("a panic once the terminal has gone"));

        std::process::exit(if panicked.is_err() {
            THE_PANIC_CAME_BACK
        } else {
            1
        });
    }
}
