//! What `bdi` puts on the alternate screen.
//!
//! `Shown` is the rows, held apart from the
//! terminal because none of it needs a tty; `Screen` is the terminal, and
//! putting it back however the run ends is what its `Drop` is for. They are
//! one module because the drawing reaches into the rows it draws.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Stdout};
use std::mem::ManuallyDrop;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{enable_raw_mode, Clear, ClearType, EnterAlternateScreen};
use ratatui::{Frame, Terminal};

use crate::app::due_after;
use crate::app::Awaited;
use crate::config::Config;
use crate::model::join::BeadKey;
use crate::model::snapshot::Snapshot;
use crate::view::draw::Dated;
use crate::view::forest::{self, Forest};
use crate::view::phrase;
use crate::view::query::{Edited, Query};
use crate::view::row::Layout;
use crate::view::{draw, Action, Edit, Freshness, Notice, Said, Typing};

use super::drive::View;
use super::keys::forest_key_rows;
use super::leaving;

/// What the config settles about the drawing, as one value read from it in
/// one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Drawing {
    /// Which cells a bead's row draws, and in what order.
    layout: Layout,
}

impl Drawing {
    pub(super) fn to(cfg: &Config) -> Self {
        Self {
            layout: cfg.row.clone(),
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
/// notice it is. Nothing rechecks these: a run never gains an inbound channel, so
/// the answer holds whether or not the reader is still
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

/// The forest on the alternate screen.
///
/// Held apart from the terminal that draws it because the terminal needs a
/// tty and none of this does.
struct Shown {
    forest: Forest,
    /// What the config in force settles about the drawing.
    drawing: Drawing,
    /// What the reader's last keystroke came to, said at the foot until their
    /// next key. Theirs and not the collector's: a collection landing
    /// a moment after the key would otherwise take the one line that says it
    /// fired off before anyone had read it.
    said: Option<Said>,
    /// The search prompt, while one is up.
    ///
    /// Held here and not on the forest for the reason the bead view's `Show`
    /// is: it is about a prompt over the rows, not about the rows. The loop
    /// holds that a prompt is up; this is what is in it.
    sought: Option<Prompt>,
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
    /// What was settled before the first collection, said until it retires.
    at_startup: Retiring,
    /// The projects whose lines the last frame drew, or nothing before the
    /// first frame, where any of them may turn out to be on it.
    dated: Option<Dated>,
}

impl Shown {
    fn of(
        snapshot: Snapshot,
        drawing: Drawing,
        at_startup: Vec<Notice>,
        started: DateTime<Utc>,
    ) -> Self {
        let mut forest = forest::flatten(snapshot);
        forest.laid_out_to(drawing.layout.clone());
        Self {
            forest,
            drawing,
            said: None,
            sought: None,
            // Nothing in flight until the loop says otherwise. A collection
            // is already running by the time this exists — the run asks for
            // one before it opens the screen — and it reaches this the way
            // every one after it does, through `collecting`.
            collecting: Vec::new(),
            lapsed: Vec::new(),
            at_startup: Retiring::settled(at_startup, started),
            dated: None,
        }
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

    /// Everything this run has to say about itself, in the order the foot
    /// should give it up: what was settled at startup, and then what stands.
    fn says(&self, now: DateTime<Utc>) -> &[Notice] {
        self.at_startup.said(now)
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
        self.sought.is_none() && self.said.take().is_some()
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
                true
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
        let Some(prompt) = self.sought.as_mut() else {
            return false;
        };
        typed_in(&mut prompt.query, text) && self.seek()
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
        true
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
        true
    }

    /// Take a snapshot just collected, reporting whether the screen has
    /// changed. One that found nothing moved changes only how long ago a
    /// project was read, and that only where a line on the screen says it.
    fn collected(&mut self, snapshot: Snapshot) -> bool {
        let dates_moved = self.dates_moved(&snapshot.read_at);
        let work_moved = self.forest.refresh(snapshot);
        work_moved || dates_moved
    }

    fn apply(&mut self, action: Action) -> bool {
        if let Action::NextMatch | Action::PreviousMatch = action {
            return self.step_match(action == Action::NextMatch);
        }
        if action == Action::Search {
            self.sought = Some(Prompt {
                query: Query::default(),
                origin: self.forest.origin(),
            });
            return true;
        }
        self.forest.apply(action)
    }
}

/// The alternate screen, and what is drawn on it.
///
/// The terminal is on the alternate screen and in raw mode for as long as
/// this lives, so dropping it puts the terminal back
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

/// A backend `Screen` hands back as it found it when it is dropped.
pub(super) trait PutBack: Backend<Error: Send + Sync + 'static> {
    fn put_back(&mut self);
}

impl Screen {
    pub(super) fn showing(
        snapshot: Snapshot,
        at_startup: Vec<Notice>,
        drawing: Drawing,
        started: DateTime<Utc>,
    ) -> anyhow::Result<Self> {
        put_the_terminal_back_on_a_panic();
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen)?;
        let terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
        // Built before anything more is asked of the terminal, so that one
        // which refuses is still put back by the `Drop` this now has.
        let screen = Self {
            terminal: ManuallyDrop::new(terminal),
            shown: Shown::of(snapshot, drawing, at_startup, started),
        };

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

        Ok(screen)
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

/// One frame: the forest, and the height the forest is told it has.
///
/// Outside the `terminal.draw` closure so a test backend can drive the whole
/// frame. This is the only place the two bands are agreed on, and `^D` and
/// `^U` are the part of that agreement nothing on screen would show was
/// broken.
///
/// Answers what the frame settles for whoever draws the next one.
#[allow(clippy::too_many_arguments)]
fn paint(
    frame: &mut Frame,
    forest: &mut Forest,
    layout: &Layout,
    foot: draw::Foot,
    collecting: &[Awaited],
    lapsed: &[String],
    now: DateTime<Utc>,
) -> Dated {
    let bands = draw::regions(frame.area());
    forest.fit(bands.forest.height as usize);
    let dated = draw::draw(frame, bands, forest, layout, collecting, lapsed, now, foot);
    Dated::on(dated, frame.buffer_mut())
}

#[cfg(panic = "abort")]
compile_error!(
    "putting the terminal back is `Screen`'s `Drop`, and a build with \
     `panic = \"abort\"` runs no `Drop`: a panic under it leaves the alternate \
     screen up, and the terminal in raw mode"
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
    fn put_back(&mut self) {
        // Ahead of the restore, mirroring the order they were turned on in.
        //
        // Every way the run can end comes through here — the loop returning
        // on 'q', a panic unwinding, and a signal, which the loop answers by
        // returning.
        leaving::leave_by_the_deadline();
        let _ = execute!(io::stdout(), DisableBracketedPaste);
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

    fn collecting(&mut self, awaited: &[Awaited]) -> bool {
        self.shown.collecting(awaited)
    }

    fn lapsed(&mut self, projects: &[String]) -> bool {
        self.shown.lapsed(projects)
    }

    fn holds_for(&self, drawn_at: DateTime<Utc>) -> Option<Duration> {
        self.shown.holds_for(drawn_at)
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

    fn focused_on(&self) -> BTreeSet<BeadKey> {
        self.shown.forest.focused_on()
    }

    fn draw(&mut self, now: DateTime<Utc>) -> anyhow::Result<()> {
        let says = self.shown.says(now).to_vec();
        let Shown {
            forest,
            collecting,
            lapsed,
            said,
            sought,
            drawing,
            dated,
            ..
        } = &mut self.shown;
        let keys = forest_key_rows(forest.is_focused());
        let foot = draw::Foot {
            standing: &says,
            said: said.as_ref(),
            prompt: sought.as_ref().map(|prompt| draw::Prompt {
                asks: phrase::SEEKING,
                query: &prompt.query,
            }),
            keys: &keys,
        };
        self.terminal.draw(|frame| {
            *dated = Some(paint(
                frame,
                forest,
                &drawing.layout,
                foot,
                collecting,
                lapsed,
                now,
            ));
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    mod driven;
    mod fold_keys;
    mod still;

    use super::*;
    use crate::app::Wanted;
    use crate::config::Scope;
    use crate::model::join::BeadKey;
    use crate::model::snapshot::{
        a_provider, Counts, Filter, Node, ProviderState, TrackerState, Tree,
    };
    use crate::model::tree::Link;
    use crate::model::types::{Edge, Status};
    use crate::tui::fixtures::{a_snapshot, arkham, ferry, reading, PATIENCE};
    use crate::tui::keys::tests::key;
    use crate::tui::keys::{action, key_row};
    use crate::view::lines::{Content, GroupKind};
    use crate::view::painted::Painted;
    use crate::view::walk::Rows;
    use crate::view::Motion;
    use chrono::Utc;
    use ratatui::crossterm::event::KeyCode;
    use ratatui::layout::Rect;
    use std::collections::BTreeMap;
    use std::collections::BTreeSet;
    use std::os::fd::AsRawFd;
    use std::process::Command;
    use std::sync::Arc;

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

    #[test]
    fn a_four_row_screen_keeps_its_key_bar() {
        the_key_bar_survives(4);
    }

    #[test]
    fn a_five_row_screen_keeps_its_key_bar() {
        the_key_bar_survives(5);
    }

    fn the_key_bar_survives(height: u16) {
        let mut forest = forest::flatten(a_grove(2));
        let screen = screen_of(&mut forest, 120, height).rows();

        assert_eq!(
            screen.last().expect("a screen with rows on it").trim_end(),
            key_row(),
            "a {height}-row screen lost its key bar: {screen:#?}"
        );
    }

    /// A tree with enough beads under it that a half-screen motion has room
    /// to land somewhere that says how far it moved.
    fn a_grove(beads: usize) -> Snapshot {
        a_grove_of((1..=beads).collect())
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
            anomalies: Vec::new(),
            orphaned_dependencies: Vec::new(),
            assignee: None,
            metadata: Default::default(),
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
            speaks_until: BTreeMap::new(),
            agents_due_at: None,
            read_for_a_pane: BTreeSet::new(),
            collected: trees,
            out_of_focus: Arc::default(),
            projects: vec!["grove".to_string()],
            scope: Scope::default(),
        }
    }

    /// One frame, drawn as `paint` draws it, on a session with nothing to
    /// say at its foot but the keys.
    /// What the reader's last keystroke left on the foot: what it came to,
    /// and what they have typed into the prompt while one is up. One argument
    /// because they are one row's worth of the same thing — the press the
    /// reader has just made — and because the frame takes enough already.
    #[derive(Default)]
    struct Pressed<'a> {
        said: Option<&'a Said>,
        prompt: Option<&'a Query>,
    }

    fn painted(
        forest: &mut Forest,
        pressed: Pressed<'_>,
        collecting: &[Awaited],
        lapsed: &[String],
        width: u16,
        height: u16,
    ) -> Painted {
        let keys = forest_key_rows(forest.is_focused());
        let foot = draw::Foot {
            standing: &[],
            said: pressed.said,
            prompt: pressed.prompt.map(|query| draw::Prompt {
                asks: phrase::SEEKING,
                query,
            }),
            keys: &keys,
        };
        Painted::drawn_by(width, height, |frame| {
            paint(
                frame,
                forest,
                &Layout::default(),
                foot,
                collecting,
                lapsed,
                an_instant(),
            );
        })
    }

    fn screen_of(forest: &mut Forest, width: u16, height: u16) -> Painted {
        painted(forest, Pressed::default(), &[], &[], width, height)
    }

    /// The same screen with a collection in flight, so a project line the
    /// collection names says what it is doing.
    fn screen_collecting(
        forest: &mut Forest,
        collecting: &[Awaited],
        width: u16,
        height: u16,
    ) -> Painted {
        painted(forest, Pressed::default(), collecting, &[], width, height)
    }

    /// On the screen a reader is looking at rather than in any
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
            painted(&mut forest, Pressed::default(), &[], lapsed, 60, 10).rows()[0].clone()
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
        screen_of(&mut forest, 60, 24).rows();
        forest.apply(Action::Move(Motion::HalfScreenDown));

        assert_eq!(
            forest.selected_line(),
            12,
            "half of the twenty-three rows the forest was given, not of the frame"
        );
    }

    impl Rows for Shown {
        fn rows(&self) -> usize {
            self.forest.rows()
        }
    }

    /// Press the key at `code` the way the loop presses it: through the
    /// table, so a test here fails when the key is bound to nothing.
    fn press(shown: &mut Shown, code: KeyCode) -> bool {
        let asked = action(key(code)).unwrap_or_else(|| panic!("{code:?} is bound to nothing"));
        shown.apply(asked)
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

    /// What every screen here draws to, unless its own subject is one of the
    /// settings.
    fn drawing() -> Drawing {
        Drawing {
            layout: Layout::default(),
        }
    }

    fn shown(snapshot: Snapshot) -> Shown {
        shown_saying(snapshot, nothing_said(), an_instant())
    }

    /// The same, over a run that settled something about itself before its
    /// first collection, opened at the instant the caller names. Both matter
    /// together: what a startup notice does is measured from when the run
    /// started, so a screen whose start is not chosen cannot be asked about
    /// it.
    fn shown_saying(snapshot: Snapshot, at_startup: Vec<Notice>, started: DateTime<Utc>) -> Shown {
        Shown::of(snapshot, drawing(), at_startup, started)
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

    /// A time of day is true for as long as it is on the screen. An age is not. A `bdi` whose projects do not poll
    /// asks nothing, so with no work moving it would sit saying `0s ago`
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

    /// The age stays on the line under the turning mark, so it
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
        let bands = draw::regions(Rect::new(0, 0, width, height));
        let rows = screen_of(&mut shown.forest, width, height).rows();
        rows[..bands.forest.height as usize].to_vec()
    }

    #[test]
    fn i_is_bound_to_nothing() {
        assert_eq!(action(key(KeyCode::Char('i'))), None);
    }

    // ---- following a bead the window names --------------------------------

    /// Nothing rechecks what was settled before the first collection, so it
    /// is true of every session there will ever be, and a foot that said it
    /// for ever would spend a row describing the ordinary way `bdi` runs.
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

    /// A run that found everything it looked for has no retirement to wake
    /// for, so the deadline is not a wakeup every run pays for.
    #[test]
    fn a_run_with_nothing_settled_at_startup_has_no_retirement_to_wake_for() {
        assert_eq!(shown(a_snapshot()).holds_for(an_instant()), None);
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
        search_for(&mut shown, "grv-1.1");
        press(&mut shown, KeyCode::Char('F'));
        shown.pressed();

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

    /// The reader's next press takes it off, whatever the press turns out to
    /// mean: it was feedback on a keystroke, not a fact about the screen. The
    /// screen has changed for that alone, so the press is one to redraw on.
    #[test]
    fn the_readers_next_press_takes_what_a_search_said_off_the_foot() {
        let mut shown = shown(a_grove(6));
        search_for(&mut shown, "grv-1.3");

        assert!(shown.pressed(), "the foot has changed");

        assert!(!foot_of(&mut shown, 80, 24).contains("the only match"));
    }

    /// With nothing on the foot to take off, a press changes nothing here,
    /// so a key bound to nothing goes on costing no redraw.
    #[test]
    fn a_press_with_nothing_said_changes_nothing() {
        assert!(!shown(a_grove(6)).pressed());
    }

    /// What happens behind the reader's back is not the reader's next
    /// action: a collection landing a moment after Enter would otherwise take
    /// the feedback off before anyone had read it.
    #[test]
    fn a_collection_landing_leaves_what_a_search_said_on_the_foot() {
        let mut shown = shown(a_grove(6));
        search_for(&mut shown, "grv-1.3");

        shown.collected(a_grove(6));

        assert!(foot_of(&mut shown, 80, 24).contains("the only match"));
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
