//! The forest and the tail, drawn into a ratatui frame, and the forest and
//! the bead drawn as a web page from the same lines.
//!
//! One module for each thing drawn — a project's line, a bead's, the groups,
//! the foot, the tail — one for the bands they are drawn into, one for the
//! colours they are drawn in, and one for the web page. What is left here is
//! the frame itself: which kind of line each row is, and the few cells that
//! more than one kind draws with.

mod bands;
pub(in crate::view) mod bead;
mod foot;
mod groups;
pub mod html;
mod project;
mod tail;
pub(crate) mod tone;

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::text::Span;
use ratatui::Frame;

use crate::app::Awaited;
use crate::model::snapshot::FailedProject;
use crate::model::types::{PaneStatus, Status};
use crate::view::fitted::{columns, indent, Fitted, GAP};
use crate::view::forest::Forest;
use crate::view::lines::{self, Content, Note, ProjectLine, Waiting};
use crate::view::palette;
use crate::view::phrase;
use crate::view::query::Query;
use crate::view::row::{status_glyph, Cell, Layout, Widths, AGENT, WARNING};
use crate::view::{Freshness, Notice, Said};

pub use bands::{key_rows, line_at, regions, Regions, TailBand};
pub(crate) use bead::identity_widths;
pub use tail::{draw_tail, Band};

use bead::{bead_line, elided_run, orphaned_line};
use foot::{notices, status_bar};
use groups::{group_line, item_line, scoped_line};
use project::{absent_line, project_line, unread_line};
use tone::status_style;

/// What every project line's freshness is drawn from: when each project was
/// last read, which projects have a read outstanding, which have lapsed, and
/// the instant this frame is being drawn at.
///
/// Gathered at the frame rather than held on the lines. A read being asked
/// for and coming back changes what a project line says without changing the
/// snapshot under it, and the mark turns between two collections' worth of
/// events — so a line that carried its own answer would have to be flattened
/// again to say anything new.
pub(super) struct Reads<'a> {
    read_at: &'a BTreeMap<String, DateTime<Utc>>,
    /// Every read outstanding — the collection in flight and whatever is
    /// queued behind it — and when each was asked for. The instant is what
    /// tells a read that is getting somewhere from one that has stopped.
    collecting: &'a [Awaited],
    /// The projects nothing has vouched for lately.
    lapsed: &'a [String],
    now: DateTime<Utc>,
}

impl<'a> Reads<'a> {
    pub(super) fn new(
        read_at: &'a BTreeMap<String, DateTime<Utc>>,
        collecting: &'a [Awaited],
        lapsed: &'a [String],
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            read_at,
            collecting,
            lapsed,
            now,
        }
    }

    /// How fresh one project is.
    ///
    /// Whether a read of it is outstanding is asked with `Wanted::names`, of
    /// the very sequence the collector is served from, so the line and the
    /// collector agree by construction rather than by argument. How the last
    /// collection of it went comes off the line, because it changes only when
    /// the snapshot does.
    fn of(&self, project: &ProjectLine) -> Option<Freshness> {
        self.of_project(&project.project, project.every_root_read)
    }

    /// How fresh a project whose tracker could not be read is: as fresh as
    /// a project whose roots were refused, since none of them was read.
    pub(super) fn of_failed(&self, failed: &FailedProject) -> Option<Freshness> {
        self.of_project(&failed.project, false)
    }

    fn of_project(&self, project: &str, every_root_read: bool) -> Option<Freshness> {
        let fresh = Freshness::of(
            self.read_at.get(project).copied(),
            Awaited::longest_for(self.collecting, project),
            every_root_read,
            self.now,
        );
        if self.lapsed.iter().any(|lapsed| lapsed == project) {
            fresh.map(Freshness::lapsed)
        } else {
            fresh
        }
    }
}

/// What the row at the foot of the screen is handed: what this run cannot
/// do, what the reader has just copied, and the keys.
///
/// `keys` arrives already named. What a key is called belongs with the
/// mapping that answers it, and this file has never known one.
pub struct Foot<'a> {
    pub standing: &'a [Notice],
    /// What the reader's last keystroke came to, until their next key or
    /// click.
    pub said: Option<&'a Said>,
    /// The prompt up at the foot, the search prompt or the entry taking a
    /// write's words, while one is.
    pub prompt: Option<Prompt<'a>>,
    /// The row of keys and every shorter form of it the loop will stand
    /// behind, fullest first.
    pub keys: &'a [String],
}

/// A prompt at the foot: what it asks for, and what the reader has typed into
/// it and where their cursor stands.
#[derive(Clone, Copy)]
pub struct Prompt<'a> {
    pub asks: &'a str,
    pub query: &'a Query,
    /// Whether what is typed is drawn as dots, as a browser draws a
    /// password.
    pub obscured: bool,
}

impl Prompt<'_> {
    /// What the prompt shows of what is typed.
    fn shown(&self) -> String {
        let typed = self.query.typed();
        if self.obscured {
            OBSCURED.repeat(typed.chars().count())
        } else {
            typed.to_string()
        }
    }

    /// The columns what is typed takes up before the cursor.
    fn columns_before_cursor(&self) -> usize {
        if self.obscured {
            self.query.characters_before_cursor()
        } else {
            self.query.columns_before_cursor()
        }
    }
}

/// What an obscured prompt draws for each character typed into it.
const OBSCURED: &str = "•";

/// The project lines a frame drew, by whether the mark and the age beside the
/// name are on it. A project in neither says nothing on the screen of how
/// fresh it is.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Dated {
    /// The projects whose line shows them, and those whose line has nothing
    /// to show yet and room for it.
    pub shown: BTreeSet<String>,
    /// The projects whose line had no room for them.
    pub cramped: BTreeSet<String>,
}

/// The mark and the age on one project's line, and where the line puts them.
pub struct DatedLine {
    project: String,
    at: Position,
    says: String,
    has_room: bool,
}

impl DatedLine {
    fn drawn(project: &ProjectLine, line: &Fitted, row: Rect) -> Self {
        let line = line.whole();
        let into = columns(line.identity) + GAP;
        Self {
            project: project.project.clone(),
            at: Position {
                x: row
                    .x
                    .saturating_add(u16::try_from(into).unwrap_or(u16::MAX)),
                y: row.y,
            },
            says: line.title.iter().map(|span| &*span.content).collect(),
            has_room: true,
        }
    }

    /// Whether each cell of what the line says holds it still. Every word
    /// here is a glyph a column wide, so the text's characters are its cells.
    fn cells<'a>(&'a self, on: &'a Buffer) -> impl Iterator<Item = bool> + 'a {
        self.says
            .chars()
            .enumerate()
            .filter(|(_, said)| *said != ' ')
            .map(|(column, said)| {
                let x = self.at.x.saturating_add(column as u16);
                on.cell((x, self.at.y))
                    .is_some_and(|cell| cell.symbol().chars().eq([said]))
            })
    }
}

impl Dated {
    /// What `lines` say that is on the finished frame, with whatever window
    /// went over them. Part of a mark and an age is as good as the whole:
    /// some of what moves is still where the reader can see it.
    pub fn on(lines: Vec<DatedLine>, frame: &Buffer) -> Self {
        let mut dated = Dated::default();
        for line in lines {
            if !line.has_room {
                dated.cramped.insert(line.project);
            } else if line.says.is_empty() || line.cells(frame).any(|there| there) {
                dated.shown.insert(line.project);
            }
        }
        dated
    }
}

/// Draw the forest and the foot into the bands `regions` gave them, leaving
/// the tail's band to whoever holds a tail. Answers the project lines it
/// drew, for `Dated::on` to look for once the frame is finished.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    frame: &mut Frame,
    bands: Regions,
    forest: &Forest,
    layout: &Layout,
    collecting: &[Awaited],
    lapsed: &[String],
    now: DateTime<Utc>,
    foot: Foot,
) -> Vec<DatedLine> {
    let mut dated = Vec::new();
    let lines = forest.lines();
    let selected = forest.selected_line();
    let height = bands.forest.height as usize;
    let widths = lines.widths();
    let reads = Reads::new(&forest.snapshot().read_at, collecting, lapsed, now);

    for (row, (at, line)) in lines.viewport(forest.from(), height).enumerate() {
        let drawn = fitted(line, widths, layout, &reads);
        let drawn = if at == selected {
            drawn.selected()
        } else {
            drawn
        };
        let row = Rect {
            y: bands.forest.y + row as u16,
            height: 1,
            ..bands.forest
        };
        let project = match &line.content {
            Content::Project(project) => Some(DatedLine::drawn(project, &drawn, row)),
            _ => None,
        };
        frame.render_widget(drawn, row);
        dated.extend(project.map(|mut line| {
            let has_room = line.cells(frame.buffer_mut()).all(|there| there);
            line.has_room = has_room;
            line
        }));
    }

    frame.render_widget(
        status_bar(
            &notices(forest.snapshot(), foot.standing),
            foot.said,
            foot.prompt
                .map(|prompt| phrase::prompt(prompt.asks, &prompt.shown())),
            foot.keys,
            forest.spine(),
            forest.is_focused(),
            bands.keys.width as usize,
        ),
        bands.keys,
    );
    if let Some(prompt) = foot.prompt {
        frame.set_cursor_position(prompt_cursor(prompt, bands.keys));
    }
    dated
}

/// Where the terminal's cursor goes while the prompt is up: in the query where
/// the reader is typing, and never past the last column of the row.
fn prompt_cursor(prompt: Prompt<'_>, row: Rect) -> Position {
    let into = columns(&[Span::raw(prompt.asks.to_string())]) + prompt.columns_before_cursor();
    let last = row.width.saturating_sub(1);
    Position {
        x: row.x + u16::try_from(into).unwrap_or(u16::MAX).min(last),
        y: row.y,
    }
}

/// One line of the forest, whatever kind it is.
pub(super) fn fitted(
    line: &lines::Line,
    widths: &Widths,
    layout: &Layout,
    reads: &Reads,
) -> Fitted {
    match &line.content {
        Content::Project(project) => {
            project_line(project, &line.prefix, reads.of(project), reads.now)
        }
        Content::Unread(unread) => unread_line(unread, &line.prefix, widths.of(&Cell::Id)),
        Content::Absent(absent) => absent_line(absent, &line.prefix, widths.of(&Cell::Id)),
        Content::Bead(row) | Content::Waiting(Waiting { row, .. }) => {
            bead_line(row, &line.prefix, widths, layout)
        }
        Content::Elided { count, .. } => elided_run(&line.prefix, &phrase::elided(*count)),
        Content::Orphaned(orphaned) => orphaned_line(orphaned, &line.prefix, widths.of(&Cell::Id)),
        Content::Note(note) => {
            let (said, style) = finding(*note);
            sentence(&line.prefix, said, style)
        }
        Content::Group(group) => group_line(&line.prefix, group),
        Content::Item(item) => item_line(&line.prefix, item),
        Content::Scoped { project } => scoped_line(&line.prefix, project),
        Content::Section { section, count } => sentence(
            &line.prefix,
            phrase::section(section, *count),
            palette::HEADING,
        ),
    }
}

/// A line that is one sentence and nothing else.
pub(super) fn sentence(prefix: &str, said: String, style: Style) -> Fitted {
    Fitted::new(
        vec![Span::raw(prefix.to_string()), Span::styled(said, style)],
        Vec::new(),
        Vec::new(),
    )
}

/// A finding about the tree above, in `bdi`'s words for it, and what it is
/// said in.
///
/// An empty forest is the one note nothing went wrong in — the trackers
/// answered and there was no work — so it alone is drawn plain, the way
/// `group_line` draws the hidden trees.
fn finding(note: Note) -> (String, Style) {
    let said = match note {
        Note::OrphanedDependencies(count) => phrase::orphaned_dependency(count),
        Note::Cycle(count) => phrase::cycle(count),
        Note::ToCheck(count) => phrase::to_check_in_the_forest(count),
        Note::Unread(count) => phrase::unread_trees(count),
        Note::FailedProjects(count) => phrase::failed_projects(count),
        Note::NoRoots => return (phrase::no_roots().to_string(), palette::PLAIN),
    };
    (format!("{WARNING} {said}"), palette::ATTENTION)
}

/// How far along something is. A tree and one epic inside it ask the same
/// question of different scopes, so they answer it in the same words.
pub(super) fn done(finished: usize, total: usize) -> String {
    format!("{finished}/{total}")
}

/// Put a cell in a row's state block, beside the ones already there.
///
/// The gap belongs *between* the cells: two that abut read as one that names
/// neither, and a gap in front of the first is spent rather than seen,
/// because the block is set against the row's right edge and the padding
/// swallows it. Every state block on a row is built this way, so there is one
/// place to be right about it rather than one per kind of row.
pub(super) fn beside(state: &mut Vec<Span<'static>>, cell: Span<'static>) {
    if !state.is_empty() {
        state.push(Span::raw(" ".repeat(GAP)));
    }
    state.push(cell);
}

pub(super) fn pane_marker(pane: &str, status: &PaneStatus) -> String {
    format!("{AGENT} {pane} {}", phrase::pane_state(status))
}

/// What a reference to a bead says, wherever one is drawn: its status, its id
/// and its title, the last two in the style the place drawing it gives them,
/// and the style of the space between them.
pub(crate) struct Reference {
    pub(crate) status: Status,
    pub(crate) id: Vec<Span<'static>>,
    pub(crate) title: Vec<Span<'static>>,
    pub(crate) between: Style,
}

impl Reference {
    /// The status's glyph, in its colour.
    pub(crate) fn glyph(&self) -> Span<'static> {
        Span::styled(
            status_glyph(&self.status).to_string(),
            status_style(&self.status),
        )
    }

    /// The reference as a run of spans: the glyph and the id a column apart,
    /// as the identity draws them, and the title clear of both.
    pub(crate) fn spans(self) -> Vec<Span<'static>> {
        let mut spans = vec![self.glyph(), Span::styled(" ", self.between)];
        spans.extend(self.id);
        spans.push(Span::styled(indent(), self.between));
        spans.extend(self.title);
        spans
    }
}

/// The box-drawing a line hangs under. It says how the tree is shaped rather
/// than how a bead is going, so it is held at the terminal's default while the
/// row around it dims or brightens. `bd list` leaves its own tree prefix
/// undimmed on a closed row too.
pub(super) fn structure(prefix: &str) -> Span<'static> {
    Span::styled(prefix.to_string(), palette::STRUCTURE)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::types::testing::key;
    use crate::model::types::Printed;
    use pretty_assertions::assert_eq;
    use ratatui::style::Color;
    use ratatui::style::Modifier;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use crate::app::Wanted;
    use crate::config::Scope;
    use crate::model::join::{AgentRef, BeadKey, JoinSource};
    use crate::model::snapshot::{
        a_provider, Counts, Filter, HiddenTree, LoosePane, Node, ProviderState, Snapshot,
        TrackerFailure, TrackerState, Tree,
    };
    use crate::model::tree::Link;
    use crate::model::types::{Edge, Status};
    use crate::model::watching::Watching;
    use crate::view::forest::flatten;
    use crate::view::row::{self, Row};
    use crate::view::{Action, Edit, Motion};
    use chrono::{DateTime, TimeZone, Utc};

    pub(super) use crate::view::painted::Painted;
    pub(super) use crate::view::tests::{does_not_say, says};

    /// The cursor is drawn after the label the prompt asks by in the
    /// columns the label takes up, which a wide character fills two of.
    #[test]
    fn the_cursor_follows_a_label_of_wide_characters() {
        let query = Query::holding("Ψ4");
        let prompt = Prompt {
            asks: "名前: ",
            query: &query,
            obscured: false,
        };

        assert_eq!(
            prompt_cursor(prompt, Rect::new(0, 0, 40, 1)),
            Position { x: 8, y: 0 }
        );
    }

    /// An obscured prompt draws a dot for each character typed, and puts the
    /// cursor after the dot of the character before it.
    #[test]
    fn an_obscured_prompt_draws_a_dot_for_each_character() {
        let mut query = Query::holding("Ψ44");
        query.edit(Edit::Back);
        let prompt = Prompt {
            asks: "Pin: ",
            query: &query,
            obscured: true,
        };

        assert_eq!(phrase::prompt(prompt.asks, &prompt.shown()), "Pin: •••");
        assert_eq!(
            prompt_cursor(prompt, Rect::new(0, 0, 40, 1)),
            Position { x: 7, y: 0 }
        );
    }

    pub(super) const OPEN: &str = "▾ ";
    pub(super) const SHUT: &str = "▸ ";
    pub(super) const BRANCH: &str = "  ├── ";
    pub(super) const LAST: &str = "  └── ";

    /// A run of closed siblings, under whichever bead the test likes: the
    /// drawing says the count and nothing about the bead it hangs under.
    pub(super) fn elided(count: usize) -> Content {
        Content::Elided {
            count,
            under: lines::Place::root(BeadKey {
                project: "dunwich".into(),
                id: "dun-7".into(),
            }),
        }
    }

    /// One forest line, behind the box-drawing a flatten would have put in
    /// front of it.
    pub(super) fn under(prefix: &str, content: Content) -> lines::Line {
        lines::Line {
            prefix: prefix.into(),
            depth: 1,
            folded: None,
            place: None,
            content,
        }
    }

    pub(super) fn counts(
        finished: usize,
        total: usize,
        live_agents: usize,
        anomalies: usize,
    ) -> Counts {
        Counts {
            total,
            finished,
            live_agents,
            anomalies,
        }
    }

    pub(super) fn tree(project: &str, root: &str, title: &str, counts: Counts) -> Tree {
        Tree {
            project: project.into(),
            root: root.into(),
            title: title.into(),
            counts,
            tracker: TrackerState::Ok,
            beads: Vec::new(),
            children: Vec::new(),
            orphaned_dependencies: Vec::new(),
            cycles: Vec::new(),
        }
    }

    pub(crate) fn node(id: &str, title: &str, status: Status) -> Node {
        Node {
            project: "summit-works".to_string(),
            id: id.into(),
            title: title.into(),
            status,
            issue_type: "task".into(),
            priority: 2,
            ready: false,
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
        }
    }

    pub(super) fn pane(pane: &str, status: PaneStatus) -> LoosePane {
        LoosePane {
            pane: key(pane),
            project: "summit-works".into(),
            cwd: "/tmp/bdi-ground/summit-works".into(),
            pane_status: status,
            display_agent: None,
            title: None,
            claim_refused: false,
        }
    }

    pub(super) fn row(node: &Node) -> Row {
        row::cells(node, Some("smt-4kd3p"), None, None)
    }

    /// A width table padding the id alone, as the default layout's forest
    /// answers.
    pub(super) fn ids(width: usize) -> Widths {
        Widths::from([(Cell::Id, width)])
    }

    /// A project whose roots all read, so its line is its name and its counts.
    pub(super) fn project(name: &str, counts: Counts) -> ProjectLine {
        ProjectLine {
            project: name.into(),
            counts,
            every_root_read: true,
        }
    }

    /// A pane with something on it, which is all most of these rows need to
    /// know about an agent.
    pub(super) fn a_pane() -> AgentRef {
        AgentRef {
            pane: key("wCM:p9"),
            pane_status: PaneStatus::Working,
            title: None,
            source: JoinSource::AgentPane,
            agent_session: None,
        }
    }

    /// A key row shaped like the real one, without importing the loop's.
    pub(super) const A_KEY_ROW: &str = "Enter focus   a all   ? keys   ^R refresh   q quit";

    /// It as the foot takes it: one form, so it goes whole or not at all.
    pub(super) fn a_key_row() -> Vec<String> {
        vec![A_KEY_ROW.to_string()]
    }

    /// A blocker no tracker holds is drawn as its id and why, as a root that
    /// would not read is, on the arm the blocker would have hung on.
    #[test]
    fn a_blocker_no_tracker_holds_is_drawn_as_its_id_and_why() {
        let orphaned = crate::model::tree::OrphanedDependency {
            id: "dun-404".into(),
            why: crate::model::tree::Unreachable::NotRead {
                projects: vec!["ferry".into()],
            },
            may_block: true,
        };
        let painted = Painted::of(
            fitted(
                &under("└┄┄ ", Content::Orphaned(orphaned)),
                &ids(7),
                &Layout::default(),
                &at_rest(),
            ),
            96,
            1,
        )
        .row(0);
        let said: String = painted.iter().map(|cell| cell.said.as_str()).collect();

        assert!(
            said.starts_with("└┄┄ ⚠ dun-404 ") && said.contains("not read: ferry"),
            "{said:?}"
        );
        assert_eq!(painted[0].style.fg, Some(Color::Reset));
        assert!(
            painted
                .iter()
                .any(|cell| cell.said.contains("not read: ferry")
                    && cell.style.fg == palette::ATTENTION.fg),
            "{painted:?}"
        );
    }

    #[test]
    fn a_note_leaves_its_box_drawing_in_the_terminals_own_colour() {
        let painted = Painted::of(
            fitted(
                &under(LAST, Content::Note(Note::OrphanedDependencies(2))),
                &ids(0),
                &Layout::default(),
                &at_rest(),
            ),
            96,
            1,
        )
        .row(0);

        assert_eq!(painted[0].said, LAST);
        assert_eq!(painted[0].style.fg, Some(Color::Reset));
        assert_eq!(painted[1].style.fg, palette::ATTENTION.fg);
    }

    /// Every other note is a fault and wears a warning. Nothing went wrong in
    /// a forest with no work left in it, and a warning over that reads as one
    /// — so it is drawn plain, in one colour the whole way across.
    #[test]
    fn the_line_for_an_empty_forest_is_drawn_in_the_terminals_own_colour() {
        let painted = Painted::of(
            fitted(
                &under("", Content::Note(Note::NoRoots)),
                &ids(0),
                &Layout::default(),
                &at_rest(),
            ),
            96,
            1,
        )
        .row(0);

        assert_eq!(painted.len(), 1, "{painted:?}");
        assert_eq!(painted[0].style.fg, Some(Color::Reset));
        assert!(!painted[0].said.contains(WARNING), "{painted:?}");
    }

    // ---- the whole frame -------------------------------------------------

    pub(super) fn snapshot(
        trees: Vec<Tree>,
        unattributed: Vec<LoosePane>,
        agents: ProviderState,
    ) -> Snapshot {
        // The projects a real collection would have named beside these trees,
        // in the order the trees arrive in.
        let mut projects: Vec<String> = Vec::new();
        for tree in &trees {
            if projects.last() != Some(&tree.project) {
                projects.push(tree.project.clone());
            }
        }
        let trees: Vec<Arc<Tree>> = trees.into_iter().map(Arc::new).collect();

        Snapshot {
            generated_at: Utc.with_ymd_and_hms(2026, 8, 30, 10, 22, 14).unwrap(),
            agents: a_provider(agents),
            filter: Filter::All,
            collected: trees.clone(),
            out_of_focus: BTreeSet::new(),
            trees,
            projects,
            views: Vec::new(),
            scope: Scope::default(),
            hidden_trees: Vec::new(),
            failed_projects: Vec::new(),
            unattributed,
            unconfigured: Vec::new(),
            conflicts: Vec::new(),
            projects_named_without_git: Vec::new(),
            unanswered_by_the_watcher: Vec::new(),
            behind_the_journal: Vec::new(),
            watcher_down: false,
            watched_by_unknown: Vec::new(),
            read_at: BTreeMap::from([("summit-works".to_string(), read_at())]),
            vouched_elsewhere: Default::default(),
            speaks_until: BTreeMap::new(),
            agents_listed_at: None,
            agents_due_at: None,
            read_for_a_pane: BTreeSet::new(),
        }
    }

    /// When the fixture's tracker was read. Half a minute before the
    /// snapshot was generated, so a frame quoting the wrong one of the two
    /// says so rather than agreeing by coincidence.
    pub(super) fn read_at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 8, 30, 10, 21, 44).unwrap()
    }

    /// The instant a test frame is drawn at: the snapshot's own. The read
    /// behind it is half a minute older, so a project line drawn from it is
    /// half a minute stale.
    pub(super) fn drawn_at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 8, 30, 10, 22, 14).unwrap()
    }

    /// Nothing has been read and nothing is being read, for the lines that
    /// say nothing about either.
    static NOTHING_READ: BTreeMap<String, DateTime<Utc>> = BTreeMap::new();

    pub(super) fn at_rest() -> Reads<'static> {
        Reads::new(&NOTHING_READ, &[], &[], drawn_at())
    }

    /// One tree of `children` open beads under an in-flight root.
    pub(super) fn grove(children: usize) -> Tree {
        let mut beads = vec![node(
            "smt-4kd3p",
            "lift the ground station",
            Status::InProgress,
        )];
        for child in 1..=children {
            beads.push(node(
                &format!("smt-4kd3p.{child}"),
                &format!("bead number {child}"),
                Status::Open,
            ));
        }

        Tree {
            counts: counts(0, beads.len(), 0, 0),
            children: under_the_root(&beads),
            beads,
            ..tree(
                "summit-works",
                "smt-4kd3p",
                "lift the ground station",
                counts(0, 0, 0, 0),
            )
        }
    }

    /// The ways down a tree of one root over leaves: every other bead hangs
    /// under the first, and nothing hangs under them.
    pub(super) fn under_the_root(beads: &[Node]) -> Vec<Vec<Link>> {
        let mut children = vec![(1..beads.len())
            .map(|bead| Link {
                bead,
                edge: Edge::ParentChild,
                first: true,
            })
            .collect()];
        children.resize(beads.len(), Vec::new());
        children
    }

    /// A forest with its first tree opened by hand. Nothing in these fixtures
    /// is staffed, so the fold default rests every tree as its header, and
    /// what these tests are about is the rows under one.
    pub(super) fn opened(snapshot: &Snapshot) -> Forest {
        let mut forest = flatten(snapshot.clone());
        forest.apply(Action::ToggleFold);
        forest
    }

    pub(super) fn frame_of(forest: &Forest, width: u16, height: u16) -> Painted {
        frame_collecting(forest, &[], width, height)
    }

    /// A collection reading `wanted`, asked for at the instant the frame is
    /// drawn — so it is a collection under way rather than one that has
    /// stopped answering.
    pub(super) fn reading(wanted: Wanted) -> Awaited {
        Awaited {
            wanted,
            asked_at: drawn_at(),
            patience: PATIENCE,
        }
    }

    /// How long the collections these tests build may go unanswered. A round
    /// number the instants are written against, rather than the configured
    /// default: what they assert is which mark a wait produces, not what the
    /// deadline is.
    pub(super) const PATIENCE: chrono::TimeDelta = chrono::TimeDelta::seconds(30);

    /// The same frame with a collection in flight, so a project line the
    /// collection names says so.
    pub(super) fn frame_collecting(
        forest: &Forest,
        collecting: &[Awaited],
        width: u16,
        height: u16,
    ) -> Painted {
        frame_with(forest, &[], collecting, width, height)
    }

    fn frame_with(
        forest: &Forest,
        standing: &[Notice],
        collecting: &[Awaited],
        width: u16,
        height: u16,
    ) -> Painted {
        let keys = a_key_row();
        Painted::drawn_by(width, height, |frame| {
            draw(
                frame,
                regions(frame.area(), forest.lines().len(), TailBand::Shown),
                forest,
                &Layout::default(),
                collecting,
                &[],
                drawn_at(),
                Foot {
                    standing,
                    said: None,
                    prompt: None,
                    keys: &keys,
                },
            );
        })
    }

    /// Where the terminal's cursor stands once a frame with the prompt up is
    /// drawn, `width` columns wide.
    fn cursor_over(query: &Query, width: u16) -> Position {
        let forest = opened(&snapshot(
            vec![grove(2)],
            Vec::new(),
            ProviderState::NotAnswering,
        ));
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 10))
            .expect("a test backend");
        terminal
            .draw(|frame| {
                draw(
                    frame,
                    regions(frame.area(), forest.lines().len(), TailBand::Shown),
                    &forest,
                    &Layout::default(),
                    &[],
                    &[],
                    drawn_at(),
                    Foot {
                        standing: &[],
                        said: None,
                        prompt: Some(Prompt {
                            asks: phrase::SEEKING,
                            query,
                            obscured: false,
                        }),
                        keys: &a_key_row(),
                    },
                );
            })
            .expect("a draw into memory");
        terminal.get_cursor_position().expect("a cursor")
    }

    fn a_query(typed: &str, edits: &[Edit]) -> Query {
        let mut query = Query::default();
        for edit in typed
            .chars()
            .map(Edit::Character)
            .chain(edits.iter().copied())
        {
            query.edit(edit);
        }
        query
    }

    /// The cursor is drawn where the reader is typing, on the foot, behind
    /// the `/` and the part of the query before it.
    #[test]
    fn the_prompt_draws_the_cursor_where_the_reader_is_typing() {
        let foot = 9;
        assert_eq!(
            cursor_over(&a_query("grv-1", &[]), 60),
            Position::new(6, foot)
        );
        assert_eq!(
            cursor_over(&a_query("grv-1", &[Edit::Start]), 60),
            Position::new(1, foot)
        );
        assert_eq!(
            cursor_over(&a_query("grv-1", &[Edit::Back, Edit::Back]), 60),
            Position::new(4, foot)
        );
    }

    /// A query longer than the row keeps its cursor on the row.
    #[test]
    fn the_cursor_stays_on_the_row_past_its_last_column() {
        assert_eq!(
            cursor_over(&a_query("a query longer than the row", &[]), 12),
            Position::new(11, 9)
        );
    }

    /// The whole screen, character for character: five rows of forest, four of
    /// reserved tail, and the foot.
    #[test]
    fn a_frame_is_the_forest_the_tails_reserved_band_and_the_foot() {
        let forest = opened(&snapshot(
            vec![grove(2)],
            Vec::new(),
            ProviderState::NotAnswering,
        ));

        assert_eq!(
            frame_of(&forest, 60, 10).rows(),
            vec![
                "▾ summit-works  ✓ 30s ago                                0/3",
                "  └── ◐ smt-4kd3p  lift the ground station               0/3",
                "      ├── ○ .1         bead number 1                        ",
                "      └── ○ .2         bead number 2                        ",
                "                                                            ",
                "                                                            ",
                "                                                            ",
                "                                                            ",
                "                                                            ",
                "⚠ no herdr session · agents are not shown                   ",
            ]
        );
    }

    /// The mark sits at the end of the watched bead's row and names nobody,
    /// and the bead nobody watches beside it carries none.
    #[test]
    fn a_frame_marks_the_row_of_a_bead_another_agent_watches() {
        let mut watched = grove(2);
        watched.beads[1].watching = Watching::Known {
            agents: Vec::new(),
            unreported: 1,
        };
        let forest = opened(&snapshot(
            vec![watched],
            Vec::new(),
            ProviderState::NotAnswering,
        ));

        assert_eq!(
            frame_of(&forest, 60, 10).rows()[1..4],
            [
                "  └── ◐ smt-4kd3p  lift the ground station               0/3",
                "      ├── ○ .1         bead number 1                       ◉",
                "      └── ○ .2         bead number 2                        ",
            ]
        );
    }

    /// A project's fraction is over every tree it holds, said in the words the
    /// reader sees: the filter takes a tree off the screen and leaves the
    /// count where it was. The group line is what says the filter is holding
    /// one back, so a fixture that quietly showed both trees fails here rather
    /// than agreeing with the fraction by coincidence.
    #[test]
    fn a_projects_fraction_counts_the_tree_the_filter_holds_back() {
        let beads = vec![node("smt-7bv1n", "raise the mast", Status::Open)];
        let mut held_back = tree(
            "summit-works",
            "smt-7bv1n",
            "raise the mast",
            Counts::over(&beads),
        );
        held_back.children = under_the_root(&beads);
        held_back.beads = beads;

        let shown = grove(2);
        let mut snapshot = snapshot(
            vec![shown.clone(), held_back.clone()],
            Vec::new(),
            ProviderState::Answering,
        );
        snapshot.filter = Filter::LiveAgents;
        snapshot.trees = vec![Arc::new(shown)];
        snapshot.hidden_trees = vec![HiddenTree::of(&held_back)];

        let frame = frame_of(&flatten(snapshot), 60, 8).rows();

        assert!(
            frame
                .iter()
                .any(|row| row.contains("1 tree with no live agent")),
            "{frame:#?}"
        );
        assert!(
            frame[0].contains("0/4"),
            "three beads on screen and one held back is four: {frame:#?}"
        );
    }

    /// The bead's own case, at the whole-frame level: a `bdi` that could not
    /// open its socket says so at the foot, and it is the same row and the
    /// same shape a herdr failure uses. Nothing above the foot changes,
    /// because nothing above the foot is wrong.
    #[test]
    fn a_socket_that_would_not_open_is_said_at_the_foot_of_the_frame() {
        let forest = opened(&snapshot(
            vec![grove(2)],
            Vec::new(),
            ProviderState::Answering,
        ));

        assert_eq!(
            frame_with(&forest, &[Notice::NoInboundChannel], &[], 80, 10).rows(),
            vec![
                "▾ summit-works  ✓ 30s ago                                                    0/3",
                "  └── ◐ smt-4kd3p  lift the ground station                                   0/3",
                "      ├── ○ .1         bead number 1                                            ",
                "      └── ○ .2         bead number 2                                            ",
                "                                                                                ",
                "                                                                                ",
                "                                                                                ",
                "                                                                                ",
                "                                                                                ",
                "⚠ bdi cannot hear about changes · every project is polled instead               ",
            ]
        );
    }

    /// The definition of done's first case, at the whole-frame level: a narrow
    /// screen cuts every row and wraps none, so the row count on screen still
    /// matches the line count in the forest.
    #[test]
    fn a_narrow_frame_cuts_every_row_and_wraps_none() {
        let forest = opened(&snapshot(
            vec![grove(2)],
            Vec::new(),
            ProviderState::Answering,
        ));
        let frame = frame_of(&forest, 24, 10).rows();

        assert_eq!(
            frame[..4].to_vec(),
            vec![
                "▾ summit-works       0/3",
                "  └── ◐ smt-4kd3p    0/3",
                "      ├── ○ .1         …",
                "      └── ○ .2         …",
            ]
        );
        assert!(
            frame[4..9].iter().all(|row| row.trim().is_empty()),
            "{frame:?}"
        );
    }

    /// The definition of done's second case: however far the selection moves,
    /// the row it is on is drawn.
    #[test]
    fn the_selected_row_is_drawn_wherever_the_selection_has_moved_to() {
        let mut forest = flatten(snapshot(
            vec![grove(40)],
            Vec::new(),
            ProviderState::Answering,
        ));

        for motion in [Motion::LastRow, Motion::FirstRow, Motion::HalfScreenDown] {
            forest.apply(Action::Move(motion));
            let at = forest.selected_line();
            let said = match &forest.lines()[at].content {
                Content::Bead(row) => row.title.clone(),
                Content::Project(line) => line.project.clone(),
                other => panic!("unexpected line under the selection: {other:?}"),
            };
            let frame = frame_of(&forest, 60, 10).rows();

            assert!(
                frame.iter().any(|row| row.contains(&said)),
                "{motion:?} put line {at} ({said}) off screen: {frame:?}"
            );
        }
    }

    /// Which row the cursor is on, and only that one.
    ///
    /// `Fitted::selected` reverses the row's whole style and moves not one
    /// word, so nothing in the symbols says where the cursor is: a frame that
    /// drew every row selected but the selected one reads the same as a
    /// correct one.
    #[test]
    fn the_row_under_the_cursor_is_the_only_one_drawn_reversed() {
        let mut forest = opened(&snapshot(
            vec![grove(2)],
            Vec::new(),
            ProviderState::Answering,
        ));
        forest.apply(Action::Move(Motion::FirstRow));
        forest.apply(Action::Move(Motion::NextRow));
        let selected = forest.selected_line();
        let lines = forest.lines().len();

        let frame = frame_of(&forest, 60, 10);

        for at in 0..lines {
            let reversed = frame
                .row(at)
                .iter()
                .all(|run| run.style.add_modifier.contains(Modifier::REVERSED));

            assert_eq!(
                reversed,
                at == selected,
                "row {at} of {lines}, cursor on {selected}: {:?}",
                frame.row(at)
            );
        }
    }

    /// The definition of done's third case: a root nobody could read renders
    /// as the root it is, the reason it failed, and — under its project's
    /// line, after the root — the panes still working there.
    #[test]
    fn a_root_that_would_not_read_draws_its_reason_and_its_projects_panes() {
        let failed = Tree::tracker_unreachable(
            "summit-works",
            "smt-4kd3p",
            TrackerFailure::Unavailable {
                command: None,
                said: None,
                unanswered: false,
            },
        );
        let forest = flatten(snapshot(
            vec![failed],
            vec![pane("wCM:p9", PaneStatus::Working)],
            ProviderState::Answering,
        ));
        let frame = frame_of(&forest, 77, 8).rows();

        assert_eq!(
            frame[..4],
            [
                "▾ summit-works  ⚠ 30s ago                                                    ",
                "  ├── ⚠ smt-4kd3p  the tracker did not answer                                ",
                "  └── ⚠ 1 unclaimed pane                                                     ",
                "      └── ◍ wCM:p9 working  /tmp/bdi-ground/summit-works                     ",
            ]
        );
    }

    /// A tracker is read whole, so a row bdi refused would cost every bead
    /// in the project, not one field on one bead. The capture holds one row
    /// of every shape bd wrote while it spelled `metadata` as a string, each
    /// a loose root, and the frame drawn from it holds every one. The badge
    /// on `phase` says the string was read as the object it spells rather
    /// than merely tolerated.
    #[test]
    fn a_tracker_written_before_the_metadata_cutover_draws_its_beads() {
        use crate::collect::agents::testing::Fake as Provider;
        use crate::collect::bd::parse_beads;
        use crate::collect::tracker::testing::{Fake, Fakes};
        use crate::config::Config;

        let cfg = Config::from_toml(
            r#"
[[projects]]
name = "dunwich"
path = "/tmp/bdi-ground/dunwich"

[[badges]]
key = "metadata.phase"
render = "{}"
"#,
        )
        .expect("the config parses");
        let capture = include_str!("../../../tests/fixtures/bd_before_the_metadata_cutover.json");
        let trackers = Fakes::default().with(
            "dunwich",
            Fake::holding(parse_beads(capture).expect("the capture parses")),
        );
        let snapshot = crate::app::run(
            &cfg,
            &Provider::holding(Vec::new()),
            &trackers,
            Filter::All,
            drawn_at(),
        );

        let frame = frame_of(&flatten(snapshot), 120, 40).rows();

        for bead in ["dun-v1", "dun-v2", "dun-v3", "dun-v4", "dun-v5", "dun-v6"] {
            assert!(
                frame.iter().any(|row| row.contains(bead)),
                "{bead} is on no row of {frame:#?}"
            );
        }
        assert!(
            frame.iter().any(|row| row.contains("vacuum-soak")),
            "the badge on phase is on no row of {frame:#?}"
        );
    }

    /// An unread root has no row of its own to measure, so its id is padded to
    /// the id column the bead rows settled between them: the reason beside it
    /// starts where their titles do.
    #[test]
    fn an_unread_roots_reason_starts_where_the_bead_rows_titles_do() {
        let unreadable = Tree::tracker_unreachable(
            "summit-works",
            "smt-7",
            TrackerFailure::Unavailable {
                command: None,
                said: None,
                unanswered: false,
            },
        );
        let forest = opened(&snapshot(
            vec![grove(1), unreadable],
            Vec::new(),
            ProviderState::Answering,
        ));
        let frame = frame_of(&forest, 70, 7).rows();

        assert_eq!(
            frame[1..4],
            [
                "  ├── ◐ smt-4kd3p  lift the ground station                         0/2",
                "  │   └── ○ .1         bead number 1                                  ",
                "  └── ⚠ smt-7      the tracker did not answer                         ",
            ]
        );
    }

    /// A root with nothing under it has no fold for a marker to stand for, so
    /// it draws none — and it still starts in the column its siblings start
    /// in, because a reader running down a project's roots finds every one of
    /// them in the same place.
    #[test]
    fn a_root_with_nothing_under_it_draws_no_marker_and_still_lines_up() {
        let unreadable = Tree::tracker_unreachable(
            "summit-works",
            "smt-4kd3p",
            TrackerFailure::Unavailable {
                command: None,
                said: None,
                unanswered: false,
            },
        );
        let forest = flatten(snapshot(
            vec![grove(2), unreadable],
            Vec::new(),
            ProviderState::Answering,
        ));
        let frame = frame_of(&forest, 90, 5).rows();
        // The project's own line wears the warning too — one of its roots
        // would not read, which is what this fixture is — so the root is
        // found by the warning and its own id together.
        let unread = frame
            .iter()
            .position(|row| row.contains(WARNING) && row.contains("smt-4kd3p"))
            .expect("the root that would not read");
        let column = |row: &str| {
            let byte = row.find("smt-4kd3p").expect("the root on the row");
            row[..byte].chars().count()
        };

        assert!(
            !frame[unread].contains(SHUT.trim()),
            "nothing opens this root, so nothing should say it is shut: {:?}",
            frame[unread]
        );
        assert_eq!(
            column(&frame[unread]),
            column(&frame[1]),
            "the mark stands where a status glyph does:\n{}\n{}",
            frame[1],
            frame[unread]
        );
    }
}
