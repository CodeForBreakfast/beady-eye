//! The bead view: the selected bead shown whole, as `bd show` shows it, in a
//! window over the forest.

use std::collections::HashMap;
use std::ops::Range;

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Span;
use ratatui::widgets::{Block, Padding};
use ratatui::Frame;
use serde_json::Value;

use crate::model::edges::Related;
use crate::model::join::BeadKey;
use crate::model::snapshot::Node;
use crate::model::types::{Comment, Edge, Status};
use crate::model::watching::Watching;
use crate::view::a2ui::{
    self, picture::Pictures, Opened, Pressable, Refusal, Surface, Takes, Touched,
};
use crate::view::draw::bead::{badge_marks, badge_style};
use crate::view::draw::tone::status_style;
use crate::view::draw::{done, key_rows, Reference};
use crate::view::fitted::{self, columns, cover, indent, Fitted, Mark, Marked};
use crate::view::forest::Forest;
use crate::view::lines::{Content, Waiting};
use crate::view::markdown;
use crate::view::palette;
use crate::view::phrase;
use crate::view::row::{self, Progress};
use crate::view::unread::Unread;
use crate::view::{Motion, Notch};

/// The section names `bd show` prints, verbatim, in the order it prints
/// them. Terminology comes from beads, and a heading is terminology.
const DESCRIPTION: &str = "DESCRIPTION";
const NOTES: &str = "NOTES";
const PARENT: &str = "PARENT";
const DEPENDS_ON: &str = "DEPENDS ON";
const CHILDREN: &str = "CHILDREN";
const BLOCKS: &str = "BLOCKS";
const COMMENTS: &str = "COMMENTS";

/// The section for the beads the description names. Neither `bd show` nor
/// beads has one, so the word is coined (see `design.md`'s terminology).
const MENTIONS: &str = "MENTIONS";

/// `bd show`'s own word for the person a bead is assigned to, lowercased to
/// sit in a row of facts rather than at the head of one.
const ASSIGNEE: &str = "assignee";

/// The words the dates row says each date under, in `design.md`'s order, and
/// the format `bd show` writes a date in.
const CREATED: &str = "created";
const UPDATED: &str = "updated";
const STARTED: &str = "started";
const CLOSED: &str = "closed";
const DEFER_UNTIL: &str = "defer until";
const DATE: &str = "%Y-%m-%d";

/// The format `bd show` writes the time a comment was written in.
const COMMENTED: &str = "%Y-%m-%d %H:%M";

/// How `bd show` separates one label from the next.
const BETWEEN_LABELS: &str = ", ";

/// `bd show`'s own arrows: up to the parent, out to what a bead waits on,
/// down to its children, back from what waits on it.
const UP: char = '↑';
const OUT: char = '→';
const DOWN: char = '↳';
const BACK: char = '←';

/// What stands in the place of an arrow for a bead only the prose names:
/// there is no edge to point along.
const NAMED: char = '·';

/// The share of the screen the window takes across: four fifths, so the
/// forest still shows beside it and a bigger terminal gets a bigger window
/// rather than the same window against a wider forest.
const SHARE: (u16, u16) = (4, 5);

/// The rows a bordered window spends on its own edges.
const BORDERS: u16 = 2;

/// The columns the window keeps clear of its border on either side.
const MARGIN: u16 = 1;

/// What that costs the width: one such column at each end.
const MARGINS: u16 = MARGIN * 2;

/// The blank row the window keeps over the head. There is none under the
/// page, which ends with a section.
const BLANK_ROW: u16 = 1;

/// The least the window is offered across: eighty-two columns inside its
/// border, so that the margin is paid for by the frame and the page still
/// gets the eighty columns `bd show` wraps its own prose at. Four fifths of
/// a small screen would be a cramped box for no gain.
const FLOOR_WIDTH: u16 = 80 + MARGINS + BORDERS;

/// `SHARE` of `screen` or `FLOOR_WIDTH`, whichever is more, and never more
/// than the screen: a screen no wider than the floor gives the window the
/// whole of it.
fn offered(screen: u16) -> u16 {
    let share = u32::from(screen) * u32::from(SHARE.0) / u32::from(SHARE.1);
    u16::try_from(share)
        .unwrap_or(u16::MAX)
        .max(FLOOR_WIDTH)
        .min(screen)
}

/// Where the bead view is looking: how far down the bead it has scrolled,
/// and how much of it the last frame had room for.
///
/// The room and the total are the frame's to say, and a motion reads them
/// off the last frame drawn — the same arrangement the forest has with its
/// half-screen. A frame is always drawn before a key is answered, so the
/// first motion never reads a window nobody has measured.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Show {
    from: usize,
    room: usize,
    total: usize,
    /// How many columns the last frame gave the page.
    width: usize,
    /// The bead this one names that the window is on, by its id, where the
    /// reader has moved to one.
    ///
    /// The bead rather than a row of the page, because a narrower window
    /// rewraps the prose above the sections and moves every row under it
    /// while moving none of the beads. And rather than an ordinal into
    /// `related`'s list, because a collection can rewrite what a bead names
    /// while the reader is still on it: an ordinal survives that and comes to
    /// stand for a different bead, so the ring moves without moving and
    /// `Enter` goes somewhere nobody pointed at. Which row it is drawn on is
    /// asked of the page each time it is drawn.
    ///
    /// Or the control the window is on, which names a Button of the bead's
    /// A2UI surface by its id and instance, for the same reason.
    on: Option<On>,
    /// Each control a press reached on the last frame, in the order the
    /// window draws them.
    controls: Vec<Control>,
    /// Whether the ring has moved since the last frame, which brings what it
    /// is on into view. Only a move does, so the reader can scroll away.
    moved: bool,
    /// The first and last row of the page the last frame drew what the ring
    /// is on across.
    ring_rows: Option<(usize, usize)>,
    /// What the reader has done to a bead's A2UI surface, where they have
    /// done anything.
    kept: Option<Kept>,
    /// The bead the reader typed a response to and has not answered yet, and
    /// what they typed.
    words: Option<(BeadKey, String)>,
}

/// What the reader has done to one bead's A2UI surface, stored as `stored`:
/// the values entered into its inputs and what they opened. Where the
/// bead's surface key comes to hold another surface, what carries into it
/// is carried as `bdi web` carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Kept {
    bead: BeadKey,
    stored: String,
    touched: Touched,
}

/// What the window's ring is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum On {
    /// One of the beads this one names, by its id.
    Bead(String),
    /// A control that a press reaches.
    Control(Control),
}

/// What a press in the window reaches, besides the beads this one names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    /// A Button or input of the bead's A2UI surface.
    Surface(Pressable),
    /// The field for the reader's own words under a surface with no Button
    /// that answers.
    Words,
    /// The Send beside that field, which answers with no Button.
    Send,
}

/// A control, and which spans of which rows it is drawn as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DrawnControl {
    control: Control,
    spans: Vec<(usize, usize)>,
}

impl Show {
    /// Move the view by one motion, reporting whether what it shows changed.
    ///
    /// The last row of the bead is as far as it goes: scrolled past it the
    /// window would hold nothing, and a motion that moved nowhere is not a
    /// change the screen needs redrawing for.
    pub fn scroll(&mut self, motion: Motion) -> bool {
        let furthest = self.total.saturating_sub(self.room);
        let half = (self.room / 2).max(1);
        let to = match motion {
            Motion::PreviousRow => self.from.saturating_sub(1),
            Motion::NextRow => self.from + 1,
            Motion::HalfScreenUp => self.from.saturating_sub(half),
            Motion::HalfScreenDown => self.from + half,
            Motion::FirstRow => 0,
            Motion::LastRow => furthest,
        }
        .min(furthest);
        let moved = to != self.from;
        self.from = to;
        moved
    }

    /// Move the view one notch of the wheel, reporting whether what it shows
    /// changed. Further than the motion the same key would make, and the same
    /// distance the config gives a notch over the forest.
    pub fn scrolled(&mut self, notch: Notch, lines: usize) -> bool {
        let to = match notch {
            Notch::Up => self.from.saturating_sub(lines),
            Notch::Down => (self.from + lines).min(self.total.saturating_sub(self.room)),
        };
        let moved = to != self.from;
        self.from = to;
        moved
    }

    /// Take the measure of the frame just drawn, so the next motion knows how
    /// far it can go — and come back inside the bead where a frame shorter
    /// than the last has left the view past its end.
    fn fit(&mut self, total: usize, room: usize) {
        self.total = total;
        self.room = room;
        self.from = self.from.min(total.saturating_sub(room));
    }

    /// The bead this one names that the window is on.
    pub fn on(&self) -> Option<&str> {
        match &self.on {
            Some(On::Bead(id)) => Some(id),
            _ => None,
        }
    }

    /// The Button or input of the bead's A2UI surface the window is on.
    pub fn on_pressable(&self) -> Option<&Pressable> {
        match self.on_control() {
            Some(Control::Surface(button)) => Some(button),
            _ => None,
        }
    }

    /// The control the window is on.
    pub fn on_control(&self) -> Option<&Control> {
        match &self.on {
            Some(On::Control(control)) => Some(control),
            _ => None,
        }
    }

    /// Each Button or input of the bead's A2UI surface a press reached on the last
    /// frame, in the order the surface draws them.
    pub fn pressable(&self) -> impl Iterator<Item = &Pressable> {
        self.controls.iter().filter_map(|control| match control {
            Control::Surface(pressable) => Some(pressable),
            Control::Words | Control::Send => None,
        })
    }

    /// Each control a press reached on the last frame, in the order the
    /// window draws them.
    pub fn controls(&self) -> &[Control] {
        &self.controls
    }

    /// Put the window on one of the beads this one names.
    pub fn go_to(&mut self, on: &str) {
        self.on = Some(On::Bead(on.to_string()));
        self.moved = true;
    }

    /// Put the window on a Button or input of the bead's A2UI surface.
    pub fn press_on(&mut self, button: Pressable) {
        self.stand_on(Control::Surface(button));
    }

    /// Put the window on a control.
    pub fn stand_on(&mut self, control: Control) {
        self.on = Some(On::Control(control));
        self.moved = true;
    }

    /// The response to `bead` the reader has typed and not sent.
    pub fn words(&self, bead: &BeadKey) -> &str {
        self.words
            .as_ref()
            .filter(|(to, _)| to == bead)
            .map_or("", |(_, words)| words)
    }

    /// Keep `words` as the response to `bead` the reader has typed, for the
    /// press that answers it.
    pub fn keep_words(&mut self, bead: BeadKey, words: String) {
        self.words = Some((bead, words));
    }

    /// Keep no response to `bead` any longer, once it has been answered.
    pub fn forget_words(&mut self, bead: &BeadKey) {
        self.words.take_if(|(to, _)| to == bead);
    }

    /// Bring what the ring is on back into view where the reader has
    /// scrolled the window off it, reporting whether they had. `Enter` asks
    /// this first, so it never presses or follows what the reader cannot see.
    pub fn bring_back_the_ring(&mut self) -> bool {
        let out_of_view = self
            .ring_rows
            .is_some_and(|(first, last)| last < self.from || first >= self.from + self.room);
        self.moved |= out_of_view;
        out_of_view
    }

    /// Keep `model` as the data model of `node`'s A2UI surface, stored as
    /// `stored`, with the value the reader has just given at `at`, a JSON
    /// Pointer, and the values they gave before.
    pub(crate) fn enter(&mut self, node: &Node, stored: &str, model: Value, at: String) {
        let touched = self.keeping(node, stored);
        touched.model = Some(model);
        touched.given.insert(at);
        touched.dropped = false;
    }

    /// Say over `node`'s A2UI surface, stored as `stored`, that it changed
    /// under an entry the reader was typing a value into and has no place
    /// for the value.
    pub(crate) fn dropped_an_entry(&mut self, node: &Node, stored: &str) {
        self.keeping(node, stored).dropped = true;
    }

    /// Carry what the reader has done to `node`'s A2UI surface into the one
    /// its surface key now holds, `stored`, where that is another, as
    /// `bdi web` carries it: the values they gave, and the ring, where it is
    /// on a Button or input the new surface draws as the same control. The
    /// ring goes nowhere where the new surface draws no such control, so
    /// that `Enter` presses nothing the reader did not mean. The window
    /// starts keeping for `node` where it was keeping for another bead.
    pub(crate) fn carry(&mut self, node: &Node, stored: Option<&str>, takes: Takes) {
        let bead = node.key();
        let kept = self.kept.take().filter(|kept| kept.bead == bead);
        let Some(stored) = stored else {
            if self.on_pressable().is_some() {
                self.go_nowhere();
            }
            return;
        };
        let kept = match kept {
            Some(kept) if kept.stored != stored => kept,
            kept => {
                self.kept = Some(kept.unwrap_or_else(|| Kept {
                    bead,
                    stored: stored.to_string(),
                    touched: Touched::default(),
                }));
                return;
            }
        };
        let carried = a2ui::carried(&kept.touched, stored, &node.id);
        if let Some(on) = self.on_pressable().cloned() {
            let holding = surface(&kept.stored, &node.id, Some(&kept.touched))
                .ok()
                .and_then(|was| was.held(&on))
                .zip(surface(stored, &node.id, Some(&carried)).ok())
                .and_then(|(held, now)| now.holding(&held, takes));
            match holding {
                Some(now) => self.on = Some(On::Control(Control::Surface(now))),
                None => self.go_nowhere(),
            }
        }
        self.kept = Some(Kept {
            bead,
            stored: stored.to_string(),
            touched: carried,
        });
    }

    /// Keep `opened` as what the reader has opened on `node`'s A2UI
    /// surface, stored as `stored`.
    pub(crate) fn open(&mut self, node: &Node, stored: &str, opened: Opened) {
        self.keeping(node, stored).opened = opened;
    }

    /// What the window keeps of what the reader has done to `node`'s A2UI
    /// surface, stored as `stored`, which starts afresh where it kept it for
    /// another bead or another surface.
    fn keeping(&mut self, node: &Node, stored: &str) -> &mut Touched {
        let bead = node.key();
        let kept = self
            .kept
            .take()
            .filter(|kept| kept.bead == bead && kept.stored == stored)
            .unwrap_or_else(|| Kept {
                bead,
                stored: stored.to_string(),
                touched: Touched::default(),
            });
        &mut self.kept.insert(kept).touched
    }

    /// What the reader has done to `node`'s A2UI surface, stored under
    /// `surface_key`, where they have done anything.
    pub(crate) fn touched_into(&self, node: &Node, surface_key: Option<&str>) -> Option<&Touched> {
        self.touched(node, surface_of(node, surface_key)?)
    }

    /// What the reader has done to `node`'s A2UI surface, stored as
    /// `stored`, where they have done anything.
    pub(crate) fn touched(&self, node: &Node, stored: &str) -> Option<&Touched> {
        self.kept
            .as_ref()
            .filter(|kept| kept.bead == node.key() && kept.stored == stored)
            .map(|kept| &kept.touched)
    }

    /// Take the window off whatever bead it was on, for a bead this one no
    /// longer names or can no longer be gone to.
    pub fn go_nowhere(&mut self) {
        self.on = None;
    }

    /// Bring `row` inside the window, where the last frame left it above or
    /// below what there was room for.
    fn reveal(&mut self, row: usize) {
        if row < self.from {
            self.from = row;
        } else if self.room > 0 && row >= self.from + self.room {
            self.from = row + 1 - self.room;
        }
    }
}

/// Which way round the ring a step goes: on, as `Tab` steps, or back, as
/// `Shift+Tab` does.
#[derive(Clone, Copy, Debug)]
pub enum Step {
    Forward,
    Back,
}

/// The bead the window moves to when the reader steps from the one it is
/// on, out of the `count` beads this one names, the way `step` goes —
/// coming round to the first past the last, or to the last before the
/// first, and passing over any the forest cannot take them to. Nothing
/// where none of them can be followed, which is the answer for a bead that
/// names none at all.
///
/// A step from nowhere lands where one would coming round from off the end
/// it starts at: on the first going forward, and on the last going back.
pub fn stepped(
    from: Option<usize>,
    count: usize,
    step: Step,
    followable: impl Fn(usize) -> bool,
) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let one_step = match step {
        Step::Forward => 1,
        Step::Back => count - 1,
    };
    let at = from.unwrap_or(match step {
        Step::Forward => count - 1,
        Step::Back => 0,
    });
    (1..=count)
        .map(|taken| (at + taken * one_step) % count)
        .find(|at| followable(*at))
}

/// Where a bead this one names sits in that list, by its id — which is what
/// turns the bead the window is on back into a step of the ring.
///
/// Nothing where this bead no longer names it, which is a collection having
/// rewritten what it names while the reader was reading it.
pub fn at(node: &Node, mentioned: &[Related], id: &str) -> Option<usize> {
    related(node, mentioned)
        .iter()
        .position(|named| named.id == id)
}

/// Whether `at` is the first place `related` names its bead. A bead can be
/// named in two sections, such as an epic that depends on its own child, and
/// the ring stands on a bead by its id, so it stops only at the first.
pub fn first_naming(related: &[&Related], at: usize) -> bool {
    related.iter().position(|named| named.id == related[at].id) == Some(at)
}

/// Every bead this one names, in the order the window draws them: its
/// parent, then what it waits on, then its children, then what waits on
/// it, which is `bd show`'s own order and the order `said` builds its
/// sections in, and last the beads its description names.
pub fn related<'a>(node: &'a Node, mentioned: &'a [Related]) -> Vec<&'a Related> {
    node.parent
        .iter()
        .chain(&node.depends_on)
        .chain(&node.children)
        .chain(&node.blocks)
        .chain(mentioned)
        .collect()
}

/// The beads the description names that the window does not already list, in
/// the order it first names them.
///
/// A candidate is a whole token `ids_in` finds. What decides is existence,
/// so a candidate gets a row only where `named_in` finds its bead.
///
/// The ring names a bead by its id alone, so an id the window lists already,
/// whichever project's bead that row is, is left out rather than made two
/// rows the ring cannot tell apart.
pub fn mentioned(forest: &Forest, node: &Node) -> Vec<Related> {
    let description = node.description().unwrap_or_default();
    let listed = related(node, &[]);
    let mut named: Vec<Related> = Vec::new();
    for (_, id) in ids_in(&description) {
        if listed.iter().any(|related| related.id == id)
            || named.iter().any(|related| related.id == id)
        {
            continue;
        }
        named.extend(named_in(forest, node, id));
    }
    named
}

/// The bead `id` stands for where `node`'s prose names it: the bead of that
/// id in `node`'s own project, where the forest draws one. A bead's prose
/// never names the bead itself.
pub fn named_in(forest: &Forest, node: &Node, id: &str) -> Option<Related> {
    if id == node.id {
        return None;
    }
    let key = BeadKey {
        project: node.project.clone(),
        id: id.to_string(),
    };
    let bead = forest
        .snapshot()
        .node(&key)
        .filter(|_| forest.draws(&key))?;
    Some(Related {
        id: bead.id.clone(),
        project: None,
        // A mention is no edge, and `Blocks` is the kind that
        // `related_row` says nothing of.
        edge: Edge::Blocks,
        status: Some(bead.status.clone()),
        title: Some(bead.title.clone()),
    })
}

/// Each whole token of `text` shaped like an id, with the byte it starts
/// at: a lower-case prefix, one hyphen, a base, and an optional dotted tail
/// of digits. A full stop after it ends a sentence and is no part of it.
pub fn ids_in(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || "-._".contains(c)))
        .map(move |token| {
            (
                token.as_ptr() as usize - text.as_ptr() as usize,
                token.trim_end_matches('.'),
            )
        })
        .filter(|(_, id)| shaped_like_an_id(id))
}

fn shaped_like_an_id(token: &str) -> bool {
    let Some((prefix, rest)) = token.split_once('-') else {
        return false;
    };
    let mut parts = rest.split('.');
    let base = parts.next().unwrap_or_default();
    let lower = |text: &str| {
        !text.is_empty()
            && text
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    };
    lower(prefix)
        && prefix.starts_with(|c: char| c.is_ascii_lowercase())
        && lower(base)
        && parts.all(|tail| !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()))
}

/// The key a bead named in a section stands for: its id, in the project it
/// names, or else in the project of the bead the selection is on.
///
/// That is the selected bead's own project rather than the tree's, which
/// differ where the tree reached the bead from another project.
pub fn key_of(forest: &Forest, related: &Related) -> Option<BeadKey> {
    let project = match &related.project {
        Some(project) => project.clone(),
        None => forest.place()?.key().project.clone(),
    };
    Some(BeadKey {
        project,
        id: related.id.clone(),
    })
}

/// Whether the forest can take the reader to a bead named in a section.
///
/// A bead the tracker's answer does not hold is not one — there is nothing
/// to go to, and the row says so where it is drawn. Neither is one no tree
/// the forest draws holds, which `bd list --all` makes an ordinary case: the
/// answer is the whole project, and the trees are what hangs under the roots
/// the config names. Both are asked of the snapshot as one question, so
/// neither depends on how a root comes to be one.
pub fn followable(forest: &Forest, related: &Related) -> bool {
    key_of(forest, related).is_some_and(|key| forest.draws(&key))
}

/// The bead as the window draws it: its rows, and the row each bead it names
/// is drawn on.
pub struct Page {
    pub rows: Vec<Vec<Span<'static>>>,
    /// The row that names the beads this one is blocked by, where it is.
    pub blocked_by: Option<usize>,
    /// The row holding the bead's badges, where it has any.
    pub badges: Option<usize>,
    /// The row the first section under the head starts on, which is the
    /// last row where the bead has no section.
    pub sections: usize,
    /// The row each of `related`'s beads was drawn on, in that order.
    pub related: Vec<usize>,
    /// Each control a press reaches, in the order the window draws them,
    /// with the spans of the page it is drawn as.
    pub(crate) controls: Vec<DrawnControl>,
    /// The sections that name beads, in the order they are drawn.
    pub tied: Vec<Tied>,
    /// The rows the description's and the notes' sections each take, from
    /// the blank over the heading, with which of the two each is.
    pub prose: Vec<(Range<usize>, Prose)>,
    /// Which spans of which rows are marked, and as what, for
    /// the rows that hold a mark at all.
    pub(crate) marks: HashMap<usize, Vec<Mark>>,
}

/// What `node` holds under `surface_key`, the key the config names for a
/// bead's A2UI surface. Nothing where the config names no key, so `bdi` draws
/// nothing from a key no configuration names.
///
/// The convention stores a surface as a JSON string. A value written as
/// anything else is given as `NOT_A_STORED_SURFACE`, which reads as
/// malformed, so the window says why it draws the description instead.
pub fn surface_of<'a>(node: &'a Node, surface_key: Option<&str>) -> Option<&'a str> {
    let key = surface_key?;
    let stored = node.metadata.get(key)?;
    if node.metadata_not_strings.contains(key) {
        return Some(NOT_A_STORED_SURFACE);
    }
    Some(stored)
}

/// The web address of each Image the bead's surface draws without its
/// picture, because `pictures` does not hold it, with what the reader has
/// done to it, `touched`. Nothing where the bead has no surface, or one the
/// window cannot draw.
pub(crate) fn wanted_pictures(
    node: &Node,
    surface_key: Option<&str>,
    touched: Option<&Touched>,
    pictures: &Pictures,
) -> Vec<String> {
    let Some(stored) = surface_of(node, surface_key) else {
        return Vec::new();
    };
    surface(stored, &node.id, touched)
        .and_then(|surface| surface.drawn_with(WANTED_AT, pictures, Takes::NoAnswer))
        .map(|drawn| drawn.wanted)
        .unwrap_or_default()
}

/// `node`'s surface as the window draws it, with what the reader has done to
/// it, `touched`. Nothing where the bead has no surface, or one the window
/// `view` last drew had no room to draw with `pictures`.
pub(crate) fn drawn_surface(
    node: &Node,
    surface_key: Option<&str>,
    touched: Option<&Touched>,
    pictures: &Pictures,
    view: &Show,
) -> Option<Surface> {
    surface_of(node, surface_key)
        .and_then(|stored| surface(stored, &node.id, touched).ok())
        .filter(|surface| {
            surface
                .drawn_with(inside_the_indent(view.width), pictures, Takes::Answers)
                .is_ok()
        })
}

/// The columns the rows under a heading have, in a page `width` wide.
fn inside_the_indent(width: usize) -> usize {
    width.saturating_sub(indent().len())
}

/// The width a surface is drawn at to learn which pictures it wants, which
/// draws the same Images at any width.
const WANTED_AT: usize = 80;

/// What a surface key holding a value that is not a string is read as: no
/// JSON at all.
const NOT_A_STORED_SURFACE: &str = "";

/// How many comments the tracker says `node` has, which is none where its
/// row does not say. A listing carries the count and not the comments.
pub fn comment_count(node: &Node) -> u64 {
    node.row
        .fields()
        .get("comment_count")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
}

/// What the window draws under `DESCRIPTION`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Describing<'a> {
    /// The description, for a bead with no A2UI surface.
    Description,
    /// The description, for the page, which draws the bead's A2UI surface
    /// with A2UI's own renderer: the section is there even where the
    /// description is empty.
    SurfaceOnThePage,
    /// The bead's A2UI surface, as its surface key stores it, the pictures
    /// the terminal holds for its Images, what the reader has done to it,
    /// where they have done anything, and the response they have typed:
    /// drawn under the description where it can be, and the description with
    /// a line saying why where not.
    Surface(&'a str, &'a Pictures, Option<&'a Touched>, &'a str),
}

impl<'a> Describing<'a> {
    /// What the window draws under `DESCRIPTION` for `node`, whose A2UI
    /// surface is stored under `surface_key`, with `pictures` drawn in it and
    /// what the reader has `touched` on it, and the `words` of the response
    /// they have typed. The description alone where the bead has no surface
    /// or the configuration names no key.
    pub(crate) fn of(
        node: &'a Node,
        surface_key: Option<&str>,
        pictures: &'a Pictures,
        touched: Option<&'a Touched>,
        words: &'a str,
    ) -> Self {
        surface_of(node, surface_key).map_or(Describing::Description, |stored| {
            Describing::Surface(stored, pictures, touched, words)
        })
    }
}

/// Whether a press on `node`'s A2UI surface answers it, given the writes made
/// to it that no read has caught up with.
pub(crate) fn answering(unread: Unread, node: &Node) -> Takes {
    if unread.awaits_a_human(node) {
        Takes::Answers
    } else {
        Takes::NoAnswer
    }
}

/// The A2UI surface `stored` for the bead `bead`, with what the reader has
/// `touched` on it, where they have done anything.
pub(crate) fn surface(
    stored: &str,
    bead: &str,
    touched: Option<&Touched>,
) -> Result<Surface, Refusal> {
    let surface = a2ui::read(stored, bead)?;
    Ok(match touched {
        Some(touched) => surface.touched_by(touched),
        None => surface,
    })
}

/// Which of a bead's two pieces of prose a run of the page's rows draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prose {
    Description,
    Notes,
}

/// What a section of the page holds: prose, the beads it names, or the
/// bead's comments.
enum Holds {
    Prose(Prose),
    Beads(Ties),
    Comments,
}

/// What ties the beads a section of the page names to the bead it shows,
/// which is what heads the section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ties {
    Parent,
    DependsOn,
    Children,
    Blocks,
    Mentions,
}

/// A section of the page that names beads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tied {
    pub ties: Ties,
    /// The first row the section takes, which is the blank over its heading.
    pub from: usize,
    /// The rows its beads are drawn on.
    pub beads: Range<usize>,
}

/// How much of what the selected line stands for is done, where the forest
/// has a fraction for it.
///
/// Read off the line rather than worked out here: it counts the whole subtree
/// under the bead, which the bead's own fields say nothing about.
pub fn fraction(forest: &Forest) -> Option<Progress> {
    match &forest.lines().get(forest.selected_line())?.content {
        Content::Bead(row) | Content::Waiting(Waiting { row, .. }) => row.progress,
        _ => None,
    }
}

/// The bead the selection is on, where it is on one.
///
/// A bead's row and a tree's header both stand for a bead, wherever the
/// header is drawn; a project's line, a group and a thing in one stand for
/// none. A root whose tree would not read carries its key and no bead
/// behind it, so it answers none too: there is nothing of it to show.
pub fn selected(forest: &Forest) -> Option<&Node> {
    forest
        .lines()
        .get(forest.selected_line())?
        .bead()
        .and_then(|key| forest.snapshot().node(key))
}

/// Where the window falls on a screen and what it holds: the bead's page,
/// the window itself, and the rows inside its border.
///
/// Worked out from the screen and the bead every time rather than kept from
/// the frame that drew: both are the caller's already, and geometry held
/// between frames is geometry that can disagree with the frame on the
/// screen.
struct Laid {
    page: Page,
    window: Rect,
    inner: Rect,
}

/// The window's own frame: the border, the column of margin inside it on
/// either side, and the blank row over the head.
fn window_block() -> Block<'static> {
    Block::bordered().padding(Padding::new(MARGIN, MARGIN, BLANK_ROW, 0))
}

#[allow(clippy::too_many_arguments)]
fn lay_out(
    area: Rect,
    node: &Node,
    describing: Describing,
    unread: Unread,
    mentioned: &[Related],
    comments: &[Comment],
    progress: Option<Progress>,
    followable: &dyn Fn(&Related) -> bool,
) -> Laid {
    let window = show_window(area);
    let inner = window_block().inner(window);
    let page = said(
        node,
        describing,
        unread,
        mentioned,
        comments,
        progress,
        inner.width as usize,
        inner.height as usize,
        followable,
    );
    Laid {
        page,
        window,
        inner,
    }
}

/// What the window drew at one point of the screen.
///
/// Everything but a control is answered by its row alone. So `Beyond` is off
/// the page up or down the screen — the window's own border, or the foot
/// beneath it — and the forest showing to the left of the window, on a row
/// the window is on, is not something this can tell from the page.
#[cfg_attr(test, derive(Debug, PartialEq))]
pub enum Drawn<'a> {
    /// A control that a press reaches.
    Control(Control),
    /// One of the beads this one names, by its id.
    Related(&'a str),
    /// A row of the page that names none: the bead's own facts, its prose, a
    /// heading, a blank.
    Page,
    /// Not the page: the window's border, or the foot beneath it.
    Beyond,
}

/// What the window drew on one row of the screen, for a pointer that has
/// landed there.
///
/// `view` is what the last frame left behind, and a frame is always drawn
/// before a press is answered, so how far down the bead it had scrolled is
/// how far down the reader was looking.
///
/// `followable` is the page's, not this answer's: a row is drawn where it is
/// drawn whatever colour its id takes, and the page a pointer landed on is
/// the page the reader was looking at.
#[allow(clippy::too_many_arguments)]
pub(crate) fn drawn_at<'a>(
    area: Rect,
    node: &'a Node,
    describing: Describing,
    unread: Unread,
    mentioned: &'a [Related],
    comments: &[Comment],
    progress: Option<Progress>,
    view: &Show,
    (column, row): (u16, u16),
    followable: &dyn Fn(&Related) -> bool,
) -> Drawn<'a> {
    let Laid { page, inner, .. } = lay_out(
        area, node, describing, unread, mentioned, comments, progress, followable,
    );
    if !(inner.y..inner.bottom()).contains(&row) {
        return Drawn::Beyond;
    }
    let at = view.from + usize::from(row - inner.y);
    let across = usize::from(column.saturating_sub(inner.x));
    let pressed = page.controls.iter().find(|drawn| {
        drawn
            .spans
            .iter()
            .filter(|(drawn, _)| *drawn == at)
            .any(|&(_, span)| {
                let starts = columns(&page.rows[at][..span]);
                (starts..starts + page.rows[at][span].width()).contains(&across)
            })
    });
    if let Some(drawn) = pressed {
        return Drawn::Control(drawn.control.clone());
    }
    related(node, mentioned)
        .into_iter()
        .zip(page.related)
        .find(|(_, drawn)| *drawn == at)
        .map_or(Drawn::Page, |(named, _)| Drawn::Related(&named.id))
}

/// Where the window sits: a drawer against the right edge, from the screen's
/// first row down to the row above the foot, whatever height the bead is.
///
/// A drawer rather than a box because what a centred window leaves showing
/// either side of it is the ends of the forest's titles — cut words on both
/// sides of a page a reader opened to read — where the right edge leaves the
/// spine, the glyphs and the ids, which read as structure.
///
/// The foot's height is asked of `key_rows` rather than counted here, so the
/// row it stops above is the row the foot is actually drawn on.
fn show_window(area: Rect) -> Rect {
    let width = offered(area.width);
    Rect {
        x: area.right() - width,
        y: area.y,
        width,
        height: area.height - key_rows(area),
    }
}

/// The bead, one screen row at a time: the head, then each section the bead
/// has something in, under the name `bd show` gives it and in its order.
///
/// The head is the forest row unfolded — every cell the row draws, at its
/// whole width, one row each — so one place decides a cell's words and the
/// row and the head cannot disagree about a bead.
///
/// No `above`, because the head has no row above it for an id to be read
/// against, so the id is drawn whole.
///
/// The name and the prose are both wrapped to `width`; every other row is cut
/// to it when drawn. A row of the forest is cut because a forest is a column
/// of rows that has to line up and the selection's geometry is worked out
/// from one row per bead, and neither holds here: the window draws one bead,
/// at whatever height that bead needs, with nothing lining up against it. The
/// title is also the line the reader opened the window for, so it is the last
/// line in it that should lose its end.
///
/// `window` is what the window has room for down the screen, which the name
/// alone is not allowed to fill — see `title_of`.
///
/// `followable` is whether the forest can take the reader to a bead this one
/// names, which only the forest can say and which decides the colour of that
/// bead's id.
///
/// `comments` are the bead's comments as last read, which no collection
/// carries.
///
/// `unread` is the write made from the window that no read has caught up
/// with, which the head says under the status, and which decides whether a
/// press on the bead's A2UI surface answers it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn said(
    node: &Node,
    describing: Describing,
    unread: Unread,
    mentioned: &[Related],
    comments: &[Comment],
    progress: Option<Progress>,
    width: usize,
    window: usize,
    followable: &dyn Fn(&Related) -> bool,
) -> Page {
    let cells = row::cells(node, None, progress, None);
    let name = named(node, Vec::new()).spans();
    let where_the_title_starts = name.iter().map(Span::width).sum::<usize>();
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    for line in title_of(
        &cells.title,
        width.saturating_sub(where_the_title_starts),
        window,
    ) {
        let mut row = if rows.is_empty() {
            name.clone()
        } else {
            vec![Span::raw(" ".repeat(where_the_title_starts))]
        };
        row.extend(line);
        rows.push(row);
    }
    if !node.labels.is_empty() {
        rows.push(indented(vec![Span::styled(
            node.labels.join(BETWEEN_LABELS),
            palette::QUIET,
        )]));
    }
    let mut facts = vec![format!("P{}", node.priority), node.issue_type.clone()];
    facts.extend(node.created_by.clone());
    facts.extend(
        node.assignee
            .as_ref()
            .map(|assignee| format!("{ASSIGNEE} {assignee}")),
    );
    rows.push(indented(vec![
        Span::styled(
            phrase::status_word(&cells.status),
            status_style(&cells.status),
        ),
        Span::raw(format!(" · {}", facts.join(" · "))),
    ]));
    match unread {
        Unread::Nothing | Unread::AgentsUnlisted => {}
        Unread::UnderWay(write) => rows.push(indented(vec![Span::styled(
            phrase::under_way(write),
            palette::ATTENTION,
        )])),
        Unread::Taken(write, _) => rows.push(indented(vec![Span::raw(phrase::done(write))])),
    }
    let mut blocked_by = None;
    if let Some(readiness) = phrase::readiness(node.ready, &node.blocked_by) {
        blocked_by = (!node.ready && !node.blocked_by.is_empty()).then_some(rows.len());
        rows.push(indented(vec![Span::raw(readiness)]));
    }
    for dates in dates(node) {
        rows.push(indented(vec![Span::raw(dates)]));
    }
    if let Some(agent) = &cells.agent {
        rows.push(indented(vec![Span::styled(agent.clone(), palette::AGENT)]));
    }
    match &node.watching {
        Watching::Unknown => {
            rows.push(indented(vec![Span::styled(
                phrase::watches_unknown(),
                palette::QUIET,
            )]));
        }
        Watching::Known { agents, unreported } => {
            let unreported = (*unreported > 0).then(|| phrase::watched_unreported(*unreported));
            for watched in agents.iter().map(phrase::watched_by).chain(unreported) {
                rows.push(indented(vec![Span::styled(
                    format!("{} {watched}", row::WATCHED),
                    palette::AGENT,
                )]));
            }
        }
    }
    for anomaly in &cells.anomalies {
        rows.push(indented(vec![Span::styled(
            row::anomaly_alone(anomaly),
            palette::ATTENTION,
        )]));
    }
    let mut marks = HashMap::new();
    let mut badges = vec![Span::raw(indent())];
    let mut marked = Vec::new();
    for badge in &cells.badges {
        if badges.len() > 1 {
            badges.push(Span::raw(indent()));
        }
        marked.extend(badge_marks(badge, fitted::Block::Identity, badges.len()));
        badges.push(Span::styled(
            badge.text.clone(),
            badge_style(badge, &cells.status),
        ));
    }
    let mut badged = None;
    if badges.len() > 1 {
        badged = Some(rows.len());
        marks.insert(rows.len(), marked);
        rows.push(badges);
    }
    if let Some(progress) = cells.progress {
        rows.push(indented(vec![Span::raw(done(
            progress.finished,
            progress.total,
        ))]));
    }
    let sections = rows.len();

    let room = inside_the_indent(width);
    let prose = |text: &str| {
        markdown::rows(text, room)
            .into_iter()
            .map(indented)
            .collect::<Vec<_>>()
    };
    let tied = |arrow: char, related: &[Related]| {
        related
            .iter()
            .map(|related| {
                let mut row = vec![Span::styled(format!("{arrow} "), palette::STRUCTURE)];
                row.extend(related_row(related, followable(related)));
                indented(row)
            })
            .collect::<Vec<_>>()
    };

    let Described {
        rows: described,
        links: mut surface_links,
        controls: mut described_controls,
    } = described(node, describing, answering(unread, node), room, &prose);
    let mut controls = Vec::new();

    let mut related = Vec::new();
    let mut lists = Vec::new();
    let mut written = Vec::new();
    for (heading, body, holds) in [
        (DESCRIPTION, described, Holds::Prose(Prose::Description)),
        (
            NOTES,
            prose(&node.notes().unwrap_or_default()),
            Holds::Prose(Prose::Notes),
        ),
        (
            PARENT,
            tied(UP, node.parent.as_slice()),
            Holds::Beads(Ties::Parent),
        ),
        (
            DEPENDS_ON,
            tied(OUT, &node.depends_on),
            Holds::Beads(Ties::DependsOn),
        ),
        (
            CHILDREN,
            tied(DOWN, &node.children),
            Holds::Beads(Ties::Children),
        ),
        (BLOCKS, tied(BACK, &node.blocks), Holds::Beads(Ties::Blocks)),
        (
            MENTIONS,
            tied(NAMED, mentioned),
            Holds::Beads(Ties::Mentions),
        ),
        (COMMENTS, commented(comments, room), Holds::Comments),
    ] {
        if body.is_empty() {
            continue;
        }
        let from = rows.len();
        rows.push(Vec::new());
        rows.push(vec![Span::styled(heading, palette::SECTION)]);
        let drawn = rows.len()..rows.len() + body.len();
        match holds {
            Holds::Prose(prose) => {
                if prose == Prose::Description {
                    for (row, link) in surface_links.drain(..) {
                        marks
                            .entry(drawn.start + row)
                            .or_insert_with(Vec::new)
                            .push(link);
                    }
                    controls.extend(described_controls.drain(..).map(|control| {
                        DrawnControl {
                            spans: control
                                .spans
                                .into_iter()
                                .map(|(row, span)| (drawn.start + row, span))
                                .collect(),
                            ..control
                        }
                    }));
                }
                written.push((from..drawn.end, prose));
            }
            Holds::Beads(ties) => {
                related.extend(drawn.clone());
                lists.push(Tied {
                    ties,
                    from,
                    beads: drawn,
                });
            }
            Holds::Comments => {}
        }
        rows.extend(body);
    }

    Page {
        rows,
        blocked_by,
        badges: badged,
        sections,
        related,
        controls,
        tied: lists,
        prose: written,
        marks,
    }
}

/// The rows under `COMMENTS`, `room` columns wide inside the indent: each
/// comment under the time it was written and who wrote it, as `bd show`
/// prints them, its text indented a step further.
fn commented(comments: &[Comment], room: usize) -> Vec<Vec<Span<'static>>> {
    let step = indent();
    comments
        .iter()
        .flat_map(|comment| {
            let head = indented(vec![
                Span::styled(
                    comment.created_at.format(COMMENTED).to_string(),
                    palette::QUIET,
                ),
                Span::raw(format!(" {}", comment.author)),
            ]);
            let text = markdown::rows(&comment.text, room.saturating_sub(step.len()))
                .into_iter()
                .map(|row| indented(indented(row)));
            std::iter::once(head).chain(text)
        })
        .collect()
}

/// The rows under `DESCRIPTION`, with the links among the surface's rows and
/// the spans of each control a press reaches, by the row of the section they
/// are on.
struct Described {
    rows: Vec<Vec<Span<'static>>>,
    links: Vec<(usize, Mark)>,
    controls: Vec<DrawnControl>,
}

/// The field for the reader's own words, holding `words`, and its Send, as
/// rows `room` columns wide inside the indent, with the spans of each by its
/// row among them.
fn answering_in_words(words: &str, room: usize) -> (Vec<Vec<Span<'static>>>, Vec<DrawnControl>) {
    let mut rows = Vec::new();
    let controls = [
        (Control::Words, phrase::response_field(words)),
        (Control::Send, phrase::response_button()),
    ]
    .into_iter()
    .map(|(control, said)| {
        let first = rows.len();
        rows.extend(markdown::wrapped(&said, room).into_iter().map(indented));
        DrawnControl {
            control,
            spans: (first..rows.len())
                // The indent is the row's first span.
                .flat_map(|row| (1..rows[row].len()).map(move |span| (row, span)))
                .collect(),
        }
    })
    .collect();
    (rows, controls)
}

/// The rows under `DESCRIPTION`, `room` columns wide inside the indent.
///
/// A surface the window draws comes under the description, less the part
/// the description marks for the surface to replace, after a quiet line
/// saying it is the surface. One it cannot draw starts with a line saying
/// why, then the description, which is the bead's record. The line wraps
/// rather than being cut, because the reason is what it is there to say.
/// Where the stored surface changed under the reader and left out something
/// they gave, a quiet line says so ahead of the description, as the page's
/// does. Where the bead takes an answer and the surface has no Button that
/// gives one, the field for the reader's own words and its Send come under
/// the surface.
fn described(
    node: &Node,
    describing: Describing,
    takes: Takes,
    room: usize,
    prose: &dyn Fn(&str) -> Vec<Vec<Span<'static>>>,
) -> Described {
    let said = node.description().unwrap_or_default();
    let description = || prose(&a2ui::without_surface(&said));
    let quiet = |said: String| {
        markdown::wrapped(&said, room)
            .into_iter()
            .map(|row| {
                let row = row
                    .into_iter()
                    .map(|span| span.patch_style(palette::QUIET))
                    .collect();
                indented(row)
            })
            .collect::<Vec<_>>()
    };
    let alone = |rows| Described {
        rows,
        links: Vec::new(),
        controls: Vec::new(),
    };
    let (stored, pictures, touched, words) = match describing {
        Describing::Description => return alone(description()),
        Describing::SurfaceOnThePage => {
            let rows = description();
            return alone(if rows.is_empty() {
                vec![Vec::new()]
            } else {
                rows
            });
        }
        Describing::Surface(stored, pictures, touched, words) => (stored, pictures, touched, words),
    };
    let dropped = if touched.is_some_and(|touched| touched.dropped) {
        quiet(phrase::surface_changed_dropping_words().to_string())
    } else {
        Vec::new()
    };
    let (drawn, answers_for_itself) = match surface(stored, &node.id, touched).and_then(|surface| {
        let drawn = surface.drawn_with(room, pictures, takes)?;
        Ok((drawn, surface.answers_for_itself()))
    }) {
        Ok(drawn) => drawn,
        Err(refusal) => {
            let mut rows = quiet(phrase::surface_refused(&refusal));
            rows.extend(dropped);
            rows.extend(description());
            return alone(rows);
        }
    };
    let above = a2ui::above_surface(&said);
    let mut rows = dropped;
    let above_rows = prose(&above);
    if !above_rows.is_empty() {
        rows.extend(above_rows);
        rows.push(Vec::new());
    }
    rows.extend(quiet(phrase::surface_drawn(above != said)));
    let first = rows.len();
    let linked = drawn
        .links
        .into_iter()
        .map(|(row, span, to)| (row, span, Marked::Link(to)));
    let placed = drawn
        .placed
        .into_iter()
        .map(|(row, span, how)| (row, span, Marked::Placed(how)));
    let links = linked
        .chain(placed)
        .map(|(row, span, is)| {
            let mark = Mark {
                block: fitted::Block::Identity,
                // The indent is the row's first span.
                at: span + 1,
                is,
            };
            (first + row, mark)
        })
        .collect();
    let mut controls: Vec<DrawnControl> = drawn
        .pressable
        .into_iter()
        .map(|button| DrawnControl {
            control: Control::Surface(button.pressable),
            spans: button
                .spans
                .into_iter()
                .map(|(row, span)| (first + row, span + 1))
                .collect(),
        })
        .collect();
    rows.extend(drawn.rows.into_iter().map(indented));
    if takes == Takes::Answers && !answers_for_itself {
        rows.push(Vec::new());
        let first = rows.len();
        let (answering, answered_by) = answering_in_words(words, room);
        rows.extend(answering);
        controls.extend(answered_by.into_iter().map(|drawn| {
            DrawnControl {
                spans: drawn
                    .spans
                    .into_iter()
                    .map(|(row, span)| (first + row, span))
                    .collect(),
                ..drawn
            }
        }));
    }
    Described {
        rows,
        links,
        controls,
    }
}

/// The bead the window shows, as the reference its head draws: its glyph,
/// its whole id, and `title`.
pub(crate) fn named(node: &Node, title: Vec<Span<'static>>) -> Reference {
    Reference {
        status: node.status.clone(),
        id: vec![Span::styled(node.id.clone(), palette::IDENTITY)],
        title,
        between: Style::new(),
    }
}

/// The bead's title in the `room` its own glyph and id leave beside it: as
/// its author wrote it where it need not be broken across rows, and broken
/// where it must be and every row of the break can be seen.
///
/// Breaking a line is what closes up the run of spaces someone typed between
/// two words, because a break is decided between words and a wrap that kept
/// them would carry a run of spaces down to the head of the next row. So a
/// title that fits is left alone: `bd show` prints the title as written and
/// the forest row beside the window draws it as written, and a window that
/// closed up a run of spaces it did not have to would be the one place on
/// the screen saying something else.
///
/// Being seen takes a column to be drawn in and a row to be drawn on, and a
/// narrow window can leave the title without either.
///
/// Without a column, `wrap` keeps itself terminating by taking the one it
/// was not offered, and the title comes back a glyph to a row — each of them
/// drawn past the edge of a window the glyph and the id already fill, so
/// every row of the name says nothing at all.
///
/// Without a row, the name fills the window on its own and the reader is
/// left with the one thing they already knew, a hundred presses above the
/// status, the priority and the prose they opened it for. Cutting is the
/// worse answer to a title in a window that has room for it and the better
/// answer to one that has not: a cut row says less than a wrapped name and
/// it says it where the reader is looking.
fn title_of(title: &str, room: usize, window: usize) -> Vec<Vec<Span<'static>>> {
    let as_written = vec![vec![Span::raw(title.to_string())]];
    if room == 0 {
        return as_written;
    }
    let broken = markdown::wrapped(title, room);
    if broken.len() == 1 || broken.len() >= window {
        return as_written;
    }
    broken
}

/// When the bead was created and updated, and when it was started and
/// closed: each said where the bead has it, on two rows rather than one so
/// that even a bead with all four fits the window at its floor. Joined on
/// one row the four dates need eighty-two columns, two more than the floor
/// offers, so the row was cut and lost the last date's end. A row is left
/// out where the half it says has no date to say.
///
/// The date the bead is deferred until has a row of its own, because it
/// turns over on the clock with nothing written, and a reader has no other
/// way to see it coming.
///
/// `bd show` prints no closed date outside `--long`, and this says one: the
/// head is the row unfolded rather than a transcript, and when a closed bead
/// closed is what a reader opening it came for.
fn dates(node: &Node) -> Vec<String> {
    let half = |pairs: &[(&str, Option<chrono::DateTime<chrono::Utc>>)]| {
        let said: Vec<String> = pairs
            .iter()
            .filter_map(|&(word, when)| when.map(|when| format!("{word} {}", when.format(DATE))))
            .collect();
        (!said.is_empty()).then(|| said.join(" · "))
    };
    [
        half(&[(CREATED, node.created_at), (UPDATED, node.updated_at)]),
        half(&[(STARTED, node.started_at), (CLOSED, node.closed_at)]),
        half(&[(DEFER_UNTIL, node.defer_until)]),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// One row indented under a heading.
fn indented(row: Vec<Span<'static>>) -> Vec<Span<'static>> {
    let mut said = vec![Span::raw(indent())];
    said.extend(row);
    said
}

/// A status glyph in the colour the forest paints it, so the same thing is
/// the same colour on both sides of the border.
/// A related bead as `bd show` lists one: its glyph, id and title, and the
/// kind of edge where the arrow alone would not say. A closed one is dimmed
/// the way `bd show` dims it, the glyph aside. A bead the answer does not
/// hold has no glyph and no title, and says so in their place.
///
/// The id is drawn in `bd`'s own blue where `followable` says the forest can
/// take the reader to the bead, and is left in the row's own tone where it
/// cannot: blue in this window means a bead you can go to. Only a row whose
/// id is blue is broken up to say so, so a row the reader cannot follow is
/// the row it always was.
fn related_row(related: &Related, followable: bool) -> Vec<Span<'static>> {
    match related_reference(related, followable) {
        Some(reference) if followable => reference.spans(),
        // Nothing on the row is broken out to be gone to, so it stays one
        // span after the glyph.
        Some(reference) => {
            let (glyph, between) = (reference.glyph(), reference.between);
            let words: String = reference.spans()[1..]
                .iter()
                .map(|span| span.content.as_ref())
                .collect();
            vec![glyph, Span::styled(words, between)]
        }
        None => vec![Span::raw(format!(
            "{}{}{}",
            related.id,
            indent(),
            phrase::not_in_the_answer()
        ))],
    }
}

/// A related bead's row as a reference to it, where the answer holds the
/// bead. Nothing where it does not, since there is then no glyph and no
/// title to draw.
pub(crate) fn related_reference(related: &Related, followable: bool) -> Option<Reference> {
    let status = related.status.as_ref()?;
    let mut title = related.title.clone().unwrap_or_default();
    if let Edge::Other(kind) = &related.edge {
        title.push_str(&format!(" · {}", phrase::edge_kind(kind)));
    }
    let tone = dimmed_if_closed(status);
    let id = if followable { palette::IDENTITY } else { tone };
    Some(Reference {
        status: status.clone(),
        id: vec![Span::styled(related.id.clone(), id)],
        title: vec![Span::styled(title, tone)],
        between: tone,
    })
}

/// A related row falls to the finished tier when the bead it names is
/// closed, as a finished row of the forest does, and otherwise says nothing
/// so the page's own tone reaches it.
fn dimmed_if_closed(status: &Status) -> Style {
    if status.is_closed() {
        palette::TIER_FINISHED
    } else {
        Style::new()
    }
}

/// Draw the bead in a window over the forest.
///
/// The ground is blanked first, which is what stops the trees showing
/// through between the rows. The bead is named in the border's title, so a
/// window too short for a single row still says which bead it is over, and
/// where the bead is taller than the window the title says how far down it
/// the reader has got. The keys are on the foot row while the window is up.
///
/// `followable` is whether the forest can take the reader to a bead this one
/// names, which only the forest can say, and the window asks it of every
/// bead named. An id it answers for is drawn in blue and the rest keep the
/// page's tone.
///
/// The bead the window is on is drawn as the forest draws the row the
/// selection is on, and brought inside the window on the frame after the
/// ring moves to it — a ring nobody can see is a ring the reader has lost.
/// After that the window stays where the reader scrolls it, until `Enter`
/// brings it back.
#[allow(clippy::too_many_arguments)]
pub(crate) fn show(
    frame: &mut Frame,
    area: Rect,
    node: &Node,
    describing: Describing,
    unread: Unread,
    mentioned: &[Related],
    comments: &[Comment],
    progress: Option<Progress>,
    view: &mut Show,
    followable: &dyn Fn(&Related) -> bool,
) {
    let Laid {
        page,
        window,
        inner,
    } = lay_out(
        area, node, describing, unread, mentioned, comments, progress, followable,
    );
    if window.is_empty() {
        return;
    }
    let mut marks = page.marks;

    let block = window_block();
    view.fit(page.rows.len(), inner.height as usize);
    view.width = inner.width as usize;
    view.controls = page
        .controls
        .iter()
        .map(|drawn| drawn.control.clone())
        .collect();
    let on = view
        .on()
        .and_then(|id| at(node, mentioned, id))
        .and_then(|at| page.related.get(at).copied());
    let moved = std::mem::take(&mut view.moved);
    if let Some(row) = on.filter(|_| moved) {
        view.reveal(row);
    }
    view.ring_rows = on.map(|row| (row, row));
    let mut rows = page.rows;
    if let Some(control) = view.on_control().cloned() {
        match page.controls.iter().find(|drawn| drawn.control == control) {
            Some(drawn) => {
                for &(row, span) in &drawn.spans {
                    let span = &mut rows[row][span];
                    span.style = span.style.patch(palette::SELECTED);
                }
                if let Some(&(first, _)) = drawn.spans.first().filter(|_| moved) {
                    view.reveal(first);
                }
                view.ring_rows = drawn
                    .spans
                    .first()
                    .zip(drawn.spans.last())
                    .map(|(&(first, _), &(last, _))| (first, last));
            }
            // A press no longer reaches it, so the ring is an offer of
            // nothing, and goes.
            None => view.go_nowhere(),
        }
    }
    let block = block.title(Span::styled(
        phrase::bead_window_title(&node.id, view.from, view.room, view.total),
        palette::TITLE,
    ));
    cover(frame, window);
    frame.render_widget(block, window);

    for (n, row) in rows
        .into_iter()
        .skip(view.from)
        .take(inner.height as usize)
        .enumerate()
    {
        let at = view.from + n;
        let drawn = Fitted::new(row, Vec::new(), Vec::new())
            .marking(marks.remove(&at).unwrap_or_default())
            .toned(palette::PAGE);
        let drawn = if on == Some(at) {
            drawn.selected()
        } else {
            drawn
        };
        frame.render_widget(
            drawn,
            Rect {
                y: inner.y + n as u16,
                ..inner
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DrawnOn;
    use crate::model::anomaly::Anomaly;
    use crate::model::badges::Badged;
    use crate::model::edges::Related;
    use crate::model::join::{AgentRef, JoinSource};
    use crate::model::types::testing::key;
    use crate::model::types::Printed;
    use crate::model::types::{Edge, PaneStatus, Status};
    use crate::model::watching::WatchingAgent;
    use crate::view::fitted::hyperlink;
    use crate::view::row::status_glyph;
    use chrono::{DateTime, Utc};
    use ratatui::backend::TestBackend;
    use ratatui::style::Modifier;
    use ratatui::Terminal;

    use crate::view::painted::{symbols, Painted, Run};
    use pretty_assertions::assert_eq;
    use ratatui::style::Color;

    /// A date as a bead carries one, from the day alone: the head says the
    /// day and nothing finer, so the time of day is noise in a fixture.
    fn when(day: &str) -> Option<DateTime<Utc>> {
        Some(
            format!("{day}T00:00:00Z")
                .parse()
                .expect("the day is a date"),
        )
    }

    fn related(id: &str, edge: Edge, status: Status, title: &str) -> Related {
        Related {
            id: id.to_string(),
            project: None,
            edge,
            status: Some(status),
            title: Some(title.to_string()),
        }
    }

    /// What `a_bead` says of itself, and what is noted on it.
    const SAID: &str = "Point it at the new bird.\n\nThe old one is gone.";
    const NOTED: &str = "The crane is booked for Tuesday.";

    /// A bead with something in every section `bd show` prints.
    fn a_bead() -> Node {
        Node {
            project: "dunwich".to_string(),
            id: "dun-7.1".to_string(),
            title: "re-point the dish".to_string(),
            status: Status::InProgress,
            issue_type: "task".to_string(),
            priority: 2,
            ready: false,
            blocked_by: Vec::new(),
            started_at: None,
            closed_at: None,
            badges: Vec::new(),
            undrawn: Vec::new(),
            watching: crate::model::watching::Watching::nobody(),
            watched_by: Some(Vec::new()),
            agent: Some(AgentRef {
                pane: key("w:p1"),
                pane_status: PaneStatus::Working,
                title: Some("lifting the mast".to_string()),
                source: JoinSource::AgentPane,
                agent_session: None,
            }),
            anomalies: Vec::new(),
            orphaned_dependencies: Vec::new(),
            row: Printed::saying(SAID, NOTED),
            created_by: Some("kim".to_string()),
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
            parent: Some(related(
                "dun-7",
                Edge::ParentChild,
                Status::InProgress,
                "lift the ground station",
            )),
            depends_on: vec![related(
                "dun-7.3",
                Edge::Blocks,
                Status::Closed,
                "lay the feeder cable",
            )],
            children: vec![related(
                "dun-7.1.1",
                Edge::ParentChild,
                Status::Open,
                "align the feed horn",
            )],
            blocks: vec![related(
                "dun-7.4",
                Edge::Blocks,
                Status::Open,
                "file the licence",
            )],
        }
    }

    /// The window over a bead none of whose references the forest draws,
    /// which is what a test that is not about following one wants: the title
    /// then offers no key it would be pressed for nothing.
    fn drawn(node: &Node, view: &mut Show, width: u16, height: u16) -> Vec<String> {
        drawn_where(node, None, view, width, height, &nothing_followable)
    }

    /// The same window over a bead the forest has a fraction for.
    fn drawn_with(
        node: &Node,
        progress: Option<Progress>,
        view: &mut Show,
        width: u16,
        height: u16,
    ) -> Vec<String> {
        drawn_where(node, progress, view, width, height, &nothing_followable)
    }

    fn drawn_where(
        node: &Node,
        progress: Option<Progress>,
        view: &mut Show,
        width: u16,
        height: u16,
        followable: &dyn Fn(&Related) -> bool,
    ) -> Vec<String> {
        drawn_describing(
            node,
            Describing::Description,
            progress,
            view,
            width,
            height,
            followable,
        )
    }

    fn drawn_describing(
        node: &Node,
        describing: Describing,
        progress: Option<Progress>,
        view: &mut Show,
        width: u16,
        height: u16,
        followable: &dyn Fn(&Related) -> bool,
    ) -> Vec<String> {
        Painted::drawn_by(width, height, |frame| {
            show(
                frame,
                frame.area(),
                node,
                describing,
                Unread::Nothing,
                &[],
                &[],
                progress,
                view,
                followable,
            )
        })
        .rows()
        .into_iter()
        .map(|row| row.trim_end().to_string())
        .collect()
    }

    /// The window over `node` with `comments` read for it.
    fn drawn_commented(node: &Node, comments: &[Comment], width: u16, height: u16) -> Vec<String> {
        Painted::drawn_by(width, height, |frame| {
            show(
                frame,
                frame.area(),
                node,
                Describing::Description,
                Unread::Nothing,
                &[],
                comments,
                None,
                &mut Show::default(),
                &nothing_followable,
            )
        })
        .rows()
        .into_iter()
        .map(|row| row.trim_end().to_string())
        .collect()
    }

    /// The whole view, character for character: `bd show`'s sections, in its
    /// order and under its names, with the agent from the join beside the
    /// row's own facts, and the way back in the title.
    #[test]
    fn the_bead_is_shown_as_bd_show_shows_it() {
        assert_eq!(
            drawn(&a_bead(), &mut Show::default(), 44, 27),
            vec![
                "┌dun-7.1───────────────────────────────────┐",
                "│                                          │",
                "│ ◐ dun-7.1  re-point the dish             │",
                "│   in_progress · P2 · task · kim          │",
                "│   ◍ lifting the mast · working           │",
                "│                                          │",
                "│ DESCRIPTION                              │",
                "│   Point it at the new bird.              │",
                "│                                          │",
                "│   The old one is gone.                   │",
                "│                                          │",
                "│ NOTES                                    │",
                "│   The crane is booked for Tuesday.       │",
                "│                                          │",
                "│ PARENT                                   │",
                "│   ↑ ◐ dun-7  lift the ground station     │",
                "│                                          │",
                "│ DEPENDS ON                               │",
                "│   → ✓ dun-7.3  lay the feeder cable      │",
                "│                                          │",
                "│ CHILDREN                                 │",
                "│   ↳ ○ dun-7.1.1  align the feed horn     │",
                "│                                          │",
                "│ BLOCKS                                   │",
                "│   ← ○ dun-7.4  file the licence          │",
                "└──────────────────────────────────────────┘",
                "",
            ]
        );
    }

    /// `bd show` prints nothing for a section the bead has nothing in, and a
    /// heading over nothing would be a claim that something was lost. The
    /// same holds of the head's own rows: a bead with no name on it and no
    /// date said of it gets neither row.
    #[test]
    fn sections_the_bead_has_nothing_for_are_left_out() {
        let bare = Node {
            agent: None,
            row: Printed::saying("", ""),
            created_by: None,
            assignee: None,
            created_at: None,
            updated_at: None,
            metadata: Default::default(),
            metadata_not_strings: Default::default(),
            project_repo: None,
            parent: None,
            depends_on: Vec::new(),
            children: Vec::new(),
            blocks: Vec::new(),
            ..a_bead()
        };

        assert_eq!(
            drawn(&bare, &mut Show::default(), 44, 6),
            vec![
                "┌dun-7.1───────────────────────────────────┐",
                "│                                          │",
                "│ ◐ dun-7.1  re-point the dish             │",
                "│   in_progress · P2 · task                │",
                "└──────────────────────────────────────────┘",
                "",
            ]
        );
    }

    /// A bead's comments come last, as `bd show` prints them: each under the
    /// time it was written and who wrote it, oldest first.
    #[test]
    fn a_beads_comments_are_shown_with_their_authors_and_times() {
        let bare = Node {
            agent: None,
            row: Printed::saying("", ""),
            created_by: None,
            assignee: None,
            created_at: None,
            updated_at: None,
            metadata: Default::default(),
            metadata_not_strings: Default::default(),
            project_repo: None,
            parent: None,
            depends_on: Vec::new(),
            children: Vec::new(),
            blocks: Vec::new(),
            ..a_bead()
        };
        let comments = [
            Comment {
                author: "Rowan Ash".to_string(),
                text: "the harbour chart is half drawn".to_string(),
                created_at: "2026-10-06T09:20:18Z".parse().expect("a time"),
            },
            Comment {
                author: "kim".to_string(),
                text: "The crane is booked.".to_string(),
                created_at: "2026-10-07T14:05:00Z".parse().expect("a time"),
            },
        ];

        assert_eq!(
            drawn_commented(&bare, &comments, 44, 12),
            vec![
                "┌dun-7.1───────────────────────────────────┐",
                "│                                          │",
                "│ ◐ dun-7.1  re-point the dish             │",
                "│   in_progress · P2 · task                │",
                "│                                          │",
                "│ COMMENTS                                 │",
                "│   2026-10-06 09:20 Rowan Ash             │",
                "│     the harbour chart is half drawn      │",
                "│   2026-10-07 14:05 kim                   │",
                "│     The crane is booked.                 │",
                "└──────────────────────────────────────────┘",
                "",
            ]
        );
    }

    /// Under the status, the window says whether the bead is ready, and what
    /// it is blocked by where it is not, in the words `bd ready` and
    /// `bd list` use. A bead that is neither says neither.
    #[test]
    fn the_head_says_whether_the_bead_is_ready_and_what_blocks_it() {
        let head = |node: &Node| drawn(node, &mut Show::default(), 44, 24)[4].clone();
        let bead = || Node {
            status: Status::Open,
            agent: None,
            ..a_bead()
        };

        assert_eq!(
            head(&Node {
                ready: true,
                ..bead()
            }),
            "│   ready                                  │"
        );
        assert_eq!(
            head(&Node {
                blocked_by: vec!["dun-9".to_string(), "hbr-2".to_string()],
                ..bead()
            }),
            "│   blocked by: dun-9, hbr-2               │"
        );
        assert_eq!(
            head(&bead()),
            "│                                          │",
            "the blank row over the description"
        );
    }

    /// A bead that has all four dates says created and updated on one row
    /// and started and closed on the next, in the order the head lists them
    /// rather than the order `bd show` prints them. `bdi-d2ra`: joined on one
    /// row the four dates need eighty-two columns, two more than the window
    /// offers at its floor, so the row was cut and lost the last date's end.
    /// Split unconditionally rather than only where the width demands it, so
    /// a reader always finds a date on the same one of two rows.
    #[test]
    fn the_head_says_when_a_bead_was_created_updated_started_and_closed() {
        let closed = Node {
            status: Status::Closed,
            created_at: when("2026-03-14"),
            started_at: when("2026-03-15"),
            closed_at: when("2026-03-20"),
            updated_at: when("2026-03-20"),
            ..a_bead()
        };

        let rows = drawn(&closed, &mut Show::default(), 90, 40);

        assert!(
            rows.iter()
                .any(|row| row.contains("created 2026-03-14 · updated 2026-03-20")),
            "{rows:#?}"
        );
        assert!(
            rows.iter()
                .any(|row| row.contains("started 2026-03-15 · closed 2026-03-20")),
            "{rows:#?}"
        );
        assert!(
            rows.iter().all(|row| !row.contains('…')),
            "a date row was cut: {rows:#?}"
        );
    }

    /// A deferral turns over on the clock with nothing written, so the head
    /// says the date a bead is put off until, on a row of its own, and says
    /// nothing for a bead with none.
    #[test]
    fn the_head_says_the_date_a_bead_is_deferred_until() {
        let deferred = Node {
            status: Status::Deferred,
            defer_until: when("2026-10-30"),
            ..a_bead()
        };

        let rows = drawn(&deferred, &mut Show::default(), 90, 40);
        assert!(
            rows.iter()
                .any(|row| row.contains("defer until 2026-10-30")),
            "{rows:#?}"
        );

        let rows = drawn(&a_bead(), &mut Show::default(), 90, 40);
        assert!(
            rows.iter().all(|row| !row.contains("defer until")),
            "{rows:#?}"
        );
    }

    /// The description in full is the point of the view, so it wraps to the
    /// window rather than being cut at it like a row is. The cut mark is
    /// what a row leaves, and nothing here may leave one on prose.
    #[test]
    fn the_description_wraps_to_the_window_rather_than_being_cut() {
        let long = Node {
            row: Printed::saying(
                "one two three four five six seven eight nine ten eleven twelve",
                NOTED,
            ),
            ..a_bead()
        };
        let rows = drawn(&long, &mut Show::default(), 30, 30);

        let wrapped: Vec<&str> = rows
            .iter()
            .skip_while(|row| !row.contains(DESCRIPTION))
            .skip(1)
            .take(3)
            .map(|row| row.trim_matches(['│', ' ']))
            .collect();
        assert_eq!(
            wrapped,
            [
                "one two three four five",
                "six seven eight nine ten",
                "eleven twelve"
            ],
            "{rows:#?}"
        );
        assert!(
            !wrapped.iter().any(|row| row.contains('…')),
            "prose is wrapped, never cut: {rows:#?}"
        );
    }

    /// A title from this project's own tracker, long enough to wrap at the
    /// width the window floors at. A short one that wrapped only in a
    /// narrowed window would be a test of the floor.
    const A_LONG_TITLE: &str = "Thirty-three of thirty-four forest rows are the terminal's default, so the three an agent is on are found by reading rather than by looking";

    fn a_bead_with_a_long_title() -> Node {
        Node {
            title: A_LONG_TITLE.to_string(),
            ..a_bead()
        }
    }

    /// The rows of the window the bead's name is drawn on: from the row its
    /// glyph and id are on down to the facts under it. Found rather than
    /// counted, because the window is centred on the screen and a name that
    /// wraps is one of the things that moves it.
    fn the_name_drawn(rows: &[String]) -> Vec<&str> {
        rows.iter()
            .skip_while(|row| !row.contains("◐ dun-7.1"))
            .take_while(|row| !row.contains("in_progress"))
            .map(String::as_str)
            .collect()
    }

    /// The line naming the bead wraps for the reason its description does:
    /// the window is the one place a reader has asked for the bead in full.
    /// The rule that cuts a title is the forest's, and it stays there — a
    /// forest is a column of rows that has to line up, and this is one bead
    /// at its own height with nothing lining up against it.
    #[test]
    fn a_title_too_long_for_the_window_wraps_rather_than_being_cut() {
        let rows = drawn(&a_bead_with_a_long_title(), &mut Show::default(), 44, 30);

        let name = the_name_drawn(&rows)
            .iter()
            .map(|row| row.trim_matches(['│', ' ']))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(
            name.strip_prefix("◐ dun-7.1  "),
            Some(A_LONG_TITLE),
            "{rows:#?}"
        );
    }

    /// The rows a wrapped title takes hang under where the title starts, so
    /// the name is a block the reader sees the extent of rather than a first
    /// line and a paragraph of strays under the glyph.
    #[test]
    fn the_rows_a_wrapped_title_takes_hang_where_the_title_starts() {
        let rows = drawn(&a_bead_with_a_long_title(), &mut Show::default(), 44, 30);
        let name = the_name_drawn(&rows);
        let (first, wrapped) = name.split_first().expect("the bead is named");
        let under = first
            .find("Thirty-three")
            .map(|at| first[..at].chars().count())
            .expect("the title starts on the row the bead is named on");

        assert!(!wrapped.is_empty(), "the title did not wrap: {rows:#?}");
        for row in wrapped {
            assert_eq!(
                row.find(|glyph: char| !matches!(glyph, '│' | ' '))
                    .map(|at| row[..at].chars().count()),
                Some(under),
                "a row of the title does not hang under it: {rows:#?}"
            );
        }
    }

    /// A title the window has room for is drawn as its author wrote it, the
    /// spaces between its words included. The forest row beside the window
    /// draws it that way and `bd show` prints it that way, and the wrap is
    /// what would close a run of them up.
    #[test]
    fn a_title_the_window_has_room_for_is_drawn_as_it_was_written() {
        let spaced = Node {
            title: "re-point   the dish".to_string(),
            ..a_bead()
        };

        assert_eq!(
            drawn(&spaced, &mut Show::default(), 44, 24)[2],
            "│ ◐ dun-7.1  re-point   the dish           │"
        );
    }

    /// A window with rows enough for the name and nothing else cuts the
    /// title too. The reader would otherwise be left with the one thing they
    /// already knew, filling the window, with the status, the priority and
    /// the prose they opened it for below its foot.
    #[test]
    fn a_window_a_wrapped_name_would_fill_cuts_the_title() {
        assert_eq!(
            drawn(&a_bead_with_a_long_title(), &mut Show::default(), 44, 7),
            vec![
                "┌dun-7.1 · 1–3 of 23───────────────────────┐",
                "│                                          │",
                "│ ◐ dun-7.1  Thirty-three of thirty-four … │",
                "│   in_progress · P2 · task · kim          │",
                "│   ◍ lifting the mast · working           │",
                "└──────────────────────────────────────────┘",
                "",
            ]
        );
    }

    /// A window whose width the bead's glyph and id already fill cuts the
    /// title on that row rather than wrapping it into nothing. The wrap comes
    /// back a glyph to a row, and every one of those rows is drawn past the
    /// window's edge — so what a title of seventeen glyphs buys the reader is
    /// seventeen rows that say nothing, with the bead's facts under the last
    /// of them.
    ///
    /// A short title in a tall window is the case that reaches this: a long
    /// one is cut for the other reason, and a short one in a short window is
    /// too.
    #[test]
    fn a_window_with_no_room_beside_the_name_cuts_the_title() {
        let rows = drawn(&a_bead(), &mut Show::default(), 15, 30);
        let named = rows
            .iter()
            .position(|row| row.contains("◐ dun-7.1"))
            .expect("the bead is named");

        assert_eq!(rows[named], "│ ◐ dun-7.1 … │", "{rows:#?}");
        assert_eq!(rows[named + 1], "│   in_progr… │", "{rows:#?}");
    }

    /// A row of the view that is neither prose nor the bead's own name — the
    /// facts under the name, a bead this one points at — is one row whatever
    /// its length, cut the way a row of the forest is. The reader asked for
    /// this bead in full, and a bead it names is somewhere to go rather than
    /// something to read here.
    #[test]
    fn a_line_that_names_another_bead_is_cut_rather_than_wrapped() {
        let named = Node {
            agent: None,
            row: Printed::saying("", ""),
            depends_on: Vec::new(),
            children: Vec::new(),
            blocks: Vec::new(),
            ..a_bead()
        };

        assert_eq!(
            drawn(&named, &mut Show::default(), 24, 10),
            vec![
                "┌dun-7.1───────────────┐",
                "│                      │",
                "│ ◐ dun-7.1  re-point  │",
                "│            the dish  │",
                "│   in_progress · P2 … │",
                "│                      │",
                "│ PARENT               │",
                "│   ↑ ◐ dun-7  lift t… │",
                "└──────────────────────┘",
                "",
            ]
        );
    }

    /// A window too short for the whole bead shows the top of it and says
    /// how to see the rest, and a motion moves it a row at a time.
    #[test]
    fn a_window_too_short_for_the_bead_scrolls_by_motion() {
        let mut view = Show::default();
        let top = drawn(&a_bead(), &mut view, 44, 6);
        assert_eq!(top[0], "┌dun-7.1 · 1–2 of 23───────────────────────┐");
        assert_eq!(top[2], "│ ◐ dun-7.1  re-point the dish             │");

        assert!(!view.scroll(Motion::PreviousRow), "already at the top");
        assert!(view.scroll(Motion::NextRow));
        let down_one = drawn(&a_bead(), &mut view, 44, 6);
        assert_eq!(down_one[2], "│   in_progress · P2 · task · kim          │");

        assert!(view.scroll(Motion::LastRow));
    }

    /// The last row of the bead is the furthest the view goes: scrolled past
    /// it there would be nothing on the screen, and a motion that moved the
    /// view nowhere is one the screen need not be redrawn for.
    #[test]
    fn the_view_stops_at_the_last_row_of_the_bead() {
        let mut view = Show::default();
        drawn(&a_bead(), &mut view, 44, 7);

        assert!(view.scroll(Motion::LastRow));
        let bottom = drawn(&a_bead(), &mut view, 44, 7);
        assert_eq!(bottom[4], "│   ← ○ dun-7.4  file the licence          │");
        assert!(!view.scroll(Motion::NextRow), "nothing below the last row");
        assert!(!view.scroll(Motion::LastRow), "already there");

        assert!(view.scroll(Motion::HalfScreenUp));
        assert!(view.scroll(Motion::FirstRow));
        assert_eq!(
            drawn(&a_bead(), &mut view, 44, 7)[2],
            "│ ◐ dun-7.1  re-point the dish             │"
        );
    }

    /// A bead that fits has nowhere to scroll to, and the title does not
    /// offer a motion that would do nothing.
    #[test]
    fn a_bead_that_fits_the_window_neither_scrolls_nor_says_it_does() {
        let mut view = Show::default();
        drawn(&a_bead(), &mut view, 44, 27);

        assert!(!view.scroll(Motion::NextRow));
        assert!(!view.scroll(Motion::LastRow));
    }

    /// Every bead the window names is named again by the row it was drawn on,
    /// which is what a pointer landing there has to be answered with.
    ///
    /// Over a screen the bead fills and one twice as tall, because the row a
    /// reference lands on follows from where the window was put — and a click
    /// worked out from a placement of its own would agree with the frame on
    /// the first screen and answer for a window nobody drew on the second.
    #[test]
    fn the_row_a_reference_was_drawn_on_names_the_bead_it_names() {
        let bead = a_bead();

        for height in [TALL, TALL * 2] {
            let mut view = Show::default();
            let rows = drawn(&bead, &mut view, WIDE, height);

            for (id, drawn_as) in [
                ("dun-7", "dun-7  lift the ground station"),
                ("dun-7.3", "dun-7.3  lay the feeder cable"),
                ("dun-7.4", "dun-7.4  file the licence"),
            ] {
                assert_eq!(
                    drawn_at(
                        over(WIDE, height),
                        &bead,
                        Describing::Description,
                        Unread::Nothing,
                        &[],
                        &[],
                        None,
                        &view,
                        (0, drawn_on(&rows, drawn_as)),
                        &nothing_followable,
                    ),
                    Drawn::Related(id),
                    "at {height} rows the row {drawn_as:?} was drawn on names \
                     another bead: {rows:#?}"
                );
            }
        }
    }

    /// A row of the page that names no bead is the page and nothing more, so
    /// a reader who aims at a reference and misses by a row keeps the window
    /// they were aiming in.
    #[test]
    fn a_row_of_the_page_that_names_no_bead_is_the_page() {
        let bead = a_bead();
        let mut view = Show::default();
        let rows = drawn(&bead, &mut view, WIDE, TALL);

        for drawn_as in ["PARENT", "Point it at the new bird", "re-point the dish"] {
            assert_eq!(
                drawn_at(
                    over(WIDE, TALL),
                    &bead,
                    Describing::Description,
                    Unread::Nothing,
                    &[],
                    &[],
                    None,
                    &view,
                    (0, drawn_on(&rows, drawn_as)),
                    &nothing_followable,
                ),
                Drawn::Page,
                "the row {drawn_as:?} was drawn on is not the page: {rows:#?}"
            );
        }
    }

    /// The window's own border is not the page. It is the row the way back is
    /// written on, and the only row off the page a window as tall as the
    /// screen has — so a reader holding a pointer alone could otherwise not
    /// leave one.
    #[test]
    fn the_windows_border_is_not_the_page() {
        let bead = a_bead();
        let mut view = Show::default();
        let rows = drawn(&bead, &mut view, WIDE, TALL);

        assert_eq!(
            drawn_at(
                over(WIDE, TALL),
                &bead,
                Describing::Description,
                Unread::Nothing,
                &[],
                &[],
                None,
                &view,
                (0, drawn_on(&rows, "┌dun-7.1")),
                &nothing_followable,
            ),
            Drawn::Beyond,
            "the title is drawn on the page: {rows:#?}"
        );
        assert_eq!(
            drawn_at(
                over(WIDE, TALL),
                &bead,
                Describing::Description,
                Unread::Nothing,
                &[],
                &[],
                None,
                &view,
                (0, drawn_on(&rows, "└─")),
                &nothing_followable,
            ),
            Drawn::Beyond,
            "the foot of the window is drawn on the page: {rows:#?}"
        );
    }

    /// And neither is the foot's row, which the window stops above and is
    /// the one row of the screen it is not drawn on.
    #[test]
    fn the_row_under_the_window_is_not_the_page() {
        let bead = a_bead();
        let mut view = Show::default();
        let over_a_taller_screen = over(WIDE, TALL * 2);
        let rows = drawn(&bead, &mut view, WIDE, TALL * 2);

        let under = drawn_on(&rows, "└─") + 1;
        assert_eq!(
            under,
            TALL * 2 - 1,
            "the window stops above the foot: {rows:#?}"
        );
        assert_eq!(
            drawn_at(
                over_a_taller_screen,
                &bead,
                Describing::Description,
                Unread::Nothing,
                &[],
                &[],
                None,
                &view,
                (0, under),
                &nothing_followable,
            ),
            Drawn::Beyond,
            "the foot's row is drawn on the page: {rows:#?}"
        );
    }

    /// A window the reader has scrolled answers for the bead now drawn on a
    /// row, not the one that was there before they moved.
    #[test]
    fn a_scrolled_window_names_what_is_drawn_on_a_row_now() {
        let bead = a_bead();
        let mut view = Show::default();
        let short = TALL / 2;
        let before = drawn(&bead, &mut view, WIDE, short);
        assert!(
            !before.iter().any(|row| row.contains("file the licence")),
            "the whole bead fits, so there is nothing to scroll: {before:#?}"
        );

        assert!(view.scroll(Motion::LastRow));
        let after = drawn(&bead, &mut view, WIDE, short);

        assert_eq!(
            drawn_at(
                over(WIDE, short),
                &bead,
                Describing::Description,
                Unread::Nothing,
                &[],
                &[],
                None,
                &view,
                (0, drawn_on(&after, "dun-7.4  file the licence")),
                &nothing_followable,
            ),
            Drawn::Related("dun-7.4"),
            "the row the last reference was scrolled onto names another bead: {after:#?}"
        );
    }

    /// A reference can be the first row of the page a scrolled window
    /// draws, and what is above it is then the blank row over the head
    /// rather than the heading it sits under.
    ///
    /// Which is what a reader aiming at that reference and missing upward
    /// hits, and the blank row is off the page, so it takes the window away.
    /// The trade is deliberate: the alternative leaves a window as tall as
    /// the screen — every window on a screen of twenty-four rows or fewer —
    /// with no row a pointer can close it on at all. A blank row inside a
    /// drawn frame can be seen; a near miss onto one costs the press that
    /// opens the window again.
    #[test]
    fn a_scrolled_window_can_draw_a_reference_under_the_blank_row() {
        let bead = a_bead();
        let mut view = Show::default();
        let barely_taller_than_the_sections = 8;
        drawn(&bead, &mut view, WIDE, barely_taller_than_the_sections);
        assert!(view.scroll(Motion::LastRow));
        let rows = drawn(&bead, &mut view, WIDE, barely_taller_than_the_sections);

        let under_the_blank_row = drawn_on(&rows, "┌dun-7.1") + 2;
        assert_eq!(
            drawn_at(
                over(WIDE, barely_taller_than_the_sections),
                &bead,
                Describing::Description,
                Unread::Nothing,
                &[],
                &[],
                None,
                &view,
                (0, under_the_blank_row),
                &nothing_followable,
            ),
            Drawn::Related("dun-7.1.1"),
            "no reference is drawn there, so this says nothing: {rows:#?}"
        );
        assert_eq!(
            drawn_at(
                over(WIDE, barely_taller_than_the_sections),
                &bead,
                Describing::Description,
                Unread::Nothing,
                &[],
                &[],
                None,
                &view,
                (0, under_the_blank_row - 1),
                &nothing_followable,
            ),
            Drawn::Beyond,
            "the blank row over the head is not the page: {rows:#?}"
        );
    }

    /// Wide enough for the bead's own rows to be drawn whole, and tall enough
    /// for every section of it.
    const WIDE: u16 = 44;
    const TALL: u16 = 27;

    /// The whole of a screen of that size.
    fn over(width: u16, height: u16) -> Rect {
        Rect::new(0, 0, width, height)
    }

    /// The row of a drawn frame something was drawn on.
    ///
    /// Read back off the frame rather than counted out, because which row
    /// anything lands on follows from the window's height and how far the
    /// view has scrolled — and a test that worked one out would be running
    /// the arithmetic it is checking a second time, green whenever both
    /// copies are wrong the same way.
    fn drawn_on(rows: &[String], drawn_as: &str) -> u16 {
        let on = rows
            .iter()
            .position(|row| row.contains(drawn_as))
            .unwrap_or_else(|| panic!("{drawn_as:?} was drawn on no row of {rows:#?}"));
        u16::try_from(on).expect("no screen is that tall")
    }

    /// A window too short for a single row of the bead still says which bead
    /// it is over: the title is the one row that survives every cut, and a
    /// reader shown a window naming nothing cannot tell what they opened.
    #[test]
    fn the_bead_is_named_in_the_windows_title_however_short_the_screen() {
        for height in [1, 2, 3, 8] {
            let rows = drawn(&a_bead(), &mut Show::default(), 44, height);
            assert!(
                rows[0].contains("dun-7.1"),
                "at {height} rows: {:?}",
                rows[0]
            );
        }
    }

    /// Degrade, never disappear: a dependency on a bead the tracker no longer
    /// holds is still listed, with the one thing the answer had of it.
    #[test]
    fn a_related_bead_the_answer_does_not_hold_is_named_as_such() {
        let orphaned = Node {
            depends_on: vec![Related {
                id: "dun-9".to_string(),
                project: None,
                edge: Edge::Blocks,
                status: None,
                title: None,
            }],
            ..a_bead()
        };
        let rows = drawn(&orphaned, &mut Show::default(), 50, 24);

        assert!(
            rows.contains(&"│   → dun-9  not found in the tracker            │".to_string()),
            "{rows:#?}"
        );
    }

    /// An edge of a kind beads may add later is listed with what it waits
    /// on, and says which kind it is, since the arrow alone reads as blocks.
    #[test]
    fn an_edge_of_a_kind_bdi_does_not_know_says_which_kind() {
        let odd = Node {
            depends_on: vec![related(
                "dun-2",
                Edge::Other("relates-to".to_string()),
                Status::Open,
                "the survey",
            )],
            ..a_bead()
        };
        let rows = drawn(&odd, &mut Show::default(), 50, 24);

        assert!(
            rows.contains(&"│   → ○ dun-2  the survey · “relates-to”         │".to_string()),
            "{rows:#?}"
        );
    }

    /// `^D` and `^U` move the view half the window, so a reader paging
    /// through a long bead lands where they expect: two rows down a
    /// four-row window, not four and not one.
    ///
    /// Eight rows of screen are what four rows of window costs: two borders,
    /// the blank row over the head, and the foot the window stops above.
    #[test]
    fn a_half_screen_motion_moves_the_view_half_the_window() {
        let mut view = Show::default();
        drawn(&a_bead(), &mut view, 44, 8);

        assert!(view.scroll(Motion::HalfScreenDown));
        assert_eq!(
            drawn(&a_bead(), &mut view, 44, 8)[2],
            "│   ◍ lifting the mast · working           │"
        );
        assert!(view.scroll(Motion::HalfScreenDown));
        assert_eq!(
            drawn(&a_bead(), &mut view, 44, 8)[2],
            "│ DESCRIPTION                              │"
        );
        assert!(view.scroll(Motion::HalfScreenUp));
        assert_eq!(
            drawn(&a_bead(), &mut view, 44, 8)[2],
            "│   ◍ lifting the mast · working           │"
        );
    }

    /// A notch of the wheel moves the view the distance it is handed, which
    /// is further than the row a key moves it — the same wheel over the same
    /// gesture covers the same ground here as over the forest.
    #[test]
    fn a_notch_moves_the_view_as_far_as_it_is_told() {
        let mut view = Show::default();
        drawn(&a_bead(), &mut view, 44, 6);
        let mut stepped = Show::default();
        drawn(&a_bead(), &mut stepped, 44, 6);

        assert!(view.scrolled(Notch::Down, 3));
        for _ in 0..3 {
            stepped.scroll(Motion::NextRow);
        }
        assert_eq!(
            drawn(&a_bead(), &mut view, 44, 6),
            drawn(&a_bead(), &mut stepped, 44, 6)
        );

        assert!(view.scrolled(Notch::Up, 3));
        assert_eq!(
            drawn(&a_bead(), &mut view, 44, 6)[2],
            "│ ◐ dun-7.1  re-point the dish             │"
        );
        assert!(!view.scrolled(Notch::Up, 3), "already at the top");
    }

    /// The window follows the terminal: on a wide screen it is four fifths of
    /// the width, against the right edge, and the prose wraps to that rather
    /// than to eighty columns or to the screen's edge.
    #[test]
    fn on_a_wide_screen_the_window_is_four_fifths_of_it_and_the_prose_wraps_there() {
        let long = Node {
            row: Printed::saying("abcde ".repeat(60).trim(), NOTED),
            ..a_bead()
        };
        let rows = drawn(&long, &mut Show::default(), 200, 60);

        let top = rows
            .iter()
            .find(|row| row.contains('┌'))
            .expect("the window's top edge is drawn");
        assert_eq!(top.chars().nth(40), Some('┌'), "{top:?}");
        assert_eq!(top.chars().nth(199), Some('┐'), "{top:?}");
        let first = rows
            .iter()
            .find(|row| row.contains("abcde"))
            .expect("the prose is drawn");
        assert_eq!(
            first.matches("abcde").count(),
            25,
            "a twenty-sixth word of five, with the space before it, would be a \
             hundred and fifty-five columns of the hundred and fifty-four left \
             inside the margin and the indent: {first:?}"
        );
        assert!(
            !first.contains('…'),
            "prose wrapped to the window is never cut at it: {first:?}"
        );
    }

    /// Four fifths of a small screen would be a cramped box, so the window
    /// is never offered less than eighty-two columns inside its border: on a
    /// screen a little wider than that, the floor wins over the proportion.
    /// Eighty-two rather than eighty is the margin being paid for by the
    /// frame, so the prose still gets the eighty it wraps at.
    #[test]
    fn a_screen_not_much_wider_than_eighty_two_columns_gives_the_window_eighty_two() {
        let rows = drawn(&a_bead(), &mut Show::default(), 90, 30);
        let top = rows
            .iter()
            .find(|row| row.contains('┌'))
            .expect("the window's top edge is drawn");
        assert_eq!(top.chars().nth(6), Some('┌'), "{top:?}");
        assert_eq!(top.chars().nth(89), Some('┐'), "{top:?}");
    }

    /// The window's three edges: the right border on the screen's last
    /// column, the top on its first row, and the bottom on the row above the
    /// foot. What the window gives up in the middle of the screen it gets
    /// back at the top and the bottom.
    #[test]
    fn the_window_is_a_drawer_against_the_right_edge_above_the_foot() {
        let rows = drawn(&a_bead(), &mut Show::default(), 120, 40);

        let top: Vec<char> = rows[0].chars().collect();
        assert_eq!(top.iter().position(|c| *c == '┌'), Some(24), "{rows:#?}");
        assert_eq!(top.iter().rposition(|c| *c == '┐'), Some(119), "{rows:#?}");
        assert_eq!(drawn_on(&rows, "└─"), 38, "{rows:#?}");
        assert_eq!(rows[39], "", "the foot's row is left clear: {rows:#?}");
    }

    /// And it is that tall whatever the bead is: a bead of four rows leaves
    /// the rest of the page blank rather than pulling the bottom border up to
    /// meet it, so the window a reader opens is the window they closed.
    #[test]
    fn a_bead_shorter_than_the_window_still_gets_the_full_height() {
        let bare = Node {
            agent: None,
            row: Printed::saying(SAID, ""),
            parent: None,
            depends_on: Vec::new(),
            children: Vec::new(),
            blocks: Vec::new(),
            ..a_bead()
        };
        let rows = drawn(&bare, &mut Show::default(), 120, 40);

        let bottom = drawn_on(&rows, "└─");
        let last_said = rows[..bottom as usize]
            .iter()
            .rposition(|row| !row.trim_matches(['│', ' ']).is_empty())
            .expect("the bead is drawn");
        assert!(
            last_said + 1 < bottom as usize,
            "the bead has to end well above the border for this to be about \
             the height: {rows:#?}"
        );
        assert_eq!(bottom, 38, "{rows:#?}");
    }

    #[test]
    fn a_window_with_no_room_inside_it_draws_nothing_inside_it() {
        assert_eq!(
            drawn(&a_bead(), &mut Show::default(), 44, 3),
            vec![
                "┌dun-7.1───────────────────────────────────┐",
                "└──────────────────────────────────────────┘",
                "",
            ]
        );
    }

    /// Every row sits one column in from each side of the border, which is
    /// what a reader asked for and what no frame compared character for
    /// character can check: the rows those compare are trimmed of their
    /// trailing spaces, and the right-hand margin is trailing spaces.
    ///
    /// A title long enough to be cut and prose long enough to wrap are what
    /// put a row against a side, and the sweep runs over screens narrower
    /// than the floor, at the floor, and wide enough for the proportion to
    /// win, so a row is cut at some widths and wrapped at others.
    #[test]
    fn no_row_is_drawn_in_the_column_beside_a_border() {
        let bead = Node {
            row: Printed::saying("abcde ".repeat(40).trim(), NOTED),
            ..a_bead_with_a_long_title()
        };
        let mut read = 0;

        for width in [16, 30, 44, 90, 200] {
            for height in 4..=26 {
                let mut view = Show::default();
                let painted = Painted::drawn_by(width, height, |frame| {
                    show(
                        frame,
                        frame.area(),
                        &bead,
                        Describing::Description,
                        Unread::Nothing,
                        &[],
                        &[],
                        None,
                        &mut view,
                        &nothing_followable,
                    );
                });
                let margins = painted.margins(
                    lay_out(
                        over(width, height),
                        &bead,
                        Describing::Description,
                        Unread::Nothing,
                        &[],
                        &[],
                        None,
                        &nothing_followable,
                    )
                    .window,
                );
                read += margins.chars().count();

                assert_eq!(
                    margins.trim(),
                    "",
                    "at {width} by {height}: {:#?}",
                    painted.rows()
                );
            }
        }

        assert!(read > 0, "the sweep drew no window with an inside to read");
    }

    // ---- colour ----------------------------------------------------------

    /// The run a word is drawn in, found by what it says rather than where it
    /// falls: a run's place on a row moves with the width and the border.
    fn run_saying(painted: &[Run], said: &str) -> Run {
        painted
            .iter()
            .find(|run| run.said.contains(said))
            .unwrap_or_else(|| panic!("{said:?} is drawn: {painted:?}"))
            .clone()
    }

    fn painted(node: &Node, width: u16, height: u16) -> Painted {
        painted_where(node, width, height, &nothing_followable)
    }

    /// The same window over a bead some of whose references the forest
    /// draws, which is what a test about where the blue falls wants.
    fn painted_where(
        node: &Node,
        width: u16,
        height: u16,
        followable: &dyn Fn(&Related) -> bool,
    ) -> Painted {
        Painted::drawn_by(width, height, |frame| {
            show(
                frame,
                frame.area(),
                node,
                Describing::Description,
                Unread::Nothing,
                &[],
                &[],
                None,
                &mut Show::default(),
                followable,
            )
        })
    }

    /// A forest that draws none of them, for the tests that are not about
    /// following one: the title then offers no key it would be pressed for
    /// nothing, and no id is blue.
    fn nothing_followable(_related: &Related) -> bool {
        false
    }

    /// A forest that draws every bead the page names, for the tests that
    /// want the keys offered and do not care which row they land on.
    fn everything_followable(_related: &Related) -> bool {
        true
    }

    /// The forest draws one bead of the page and not the rest, which is what
    /// puts a followable row and an unfollowable one on the same screen.
    fn only(id: &'static str) -> impl Fn(&Related) -> bool {
        move |related: &Related| related.id == id
    }

    /// What every run of the window that answers `chosen` says, in the order
    /// the window draws them, with the border they are written inside taken
    /// off and the blanks dropped.
    fn said_where(painted: &Painted, chosen: impl Fn(&Run) -> bool) -> Vec<String> {
        (0..painted.rows().len())
            .flat_map(|y| painted.row(y))
            .filter(|run| chosen(run))
            .map(|run| {
                run.said
                    .replace(['│', '─', '┌', '┐', '└', '┘'], "")
                    .trim()
                    .to_string()
            })
            .filter(|said| !said.is_empty())
            .collect()
    }

    /// One of each status the forest gives a colour, so a loop over them
    /// covers the palette.
    fn every_coloured_status() -> [Status; 7] {
        [
            Status::InProgress,
            Status::Hooked,
            Status::Blocked,
            Status::Closed,
            Status::Deferred,
            Status::Pinned,
            Status::Other("triage".into()),
        ]
    }

    /// The same thing is the same colour on both sides of the border: the
    /// glyph at the top of the window goes through the rule the forest's
    /// glyph goes through.
    #[test]
    fn the_glyph_is_painted_the_colour_the_forest_paints_it() {
        for status in every_coloured_status() {
            let bead = Node {
                status: status.clone(),
                ..a_bead()
            };
            let top = painted(&bead, 44, 24).row(2);

            let glyph = run_saying(&top, &status_glyph(&status).to_string());
            assert_eq!(glyph.said, status_glyph(&status).to_string(), "{top:?}");
            assert_eq!(
                glyph.style.fg,
                status_style(&status).fg,
                "{status:?}: {top:?}"
            );
        }
    }

    /// `bd` sends no escape for an open bead, so the glyph inherits its row's
    /// brightness as the forest's does — and the head of the page is the
    /// terminal's own.
    #[test]
    fn an_open_glyph_at_the_head_of_the_page_is_the_terminals_own() {
        let open = Node {
            status: Status::Open,
            ..a_bead()
        };
        let top = painted(&open, 44, 24).row(2);

        assert_eq!(
            run_saying(&top, "○").style.fg,
            Some(Color::Reset),
            "{top:?}"
        );
    }

    /// The agent is the one thing on the page `bd` cannot say, and it keeps
    /// the colour the forest gives it.
    #[test]
    fn the_agent_marker_is_painted_live_as_the_forest_paints_it() {
        let marker = painted(&a_bead(), 44, 27).row(4);

        assert_eq!(
            run_saying(&marker, "◍ lifting the mast · working").style.fg,
            palette::AGENT.fg,
            "{marker:?}"
        );
    }

    /// Read off `bd show` 1.2.2's own output: the id at the head of the page
    /// is always this blue, whatever the status.
    #[test]
    fn the_id_is_painted_the_blue_bd_show_paints_it() {
        let top = painted(&a_bead(), 44, 27).row(2);

        assert_eq!(
            run_saying(&top, "dun-7.1").style.fg,
            Some(Color::Rgb(89, 194, 255)),
            "{top:?}"
        );
        assert_eq!(
            run_saying(&top, "re-point the dish").style.fg,
            Some(Color::Reset),
            "the title is the terminal's own: {top:?}"
        );
    }

    /// `bd show` says the status word in the status colour; the priority,
    /// the type and the owner take no colour of their own and are the page's.
    #[test]
    fn the_facts_row_says_the_status_in_its_colour_and_the_rest_on_the_page() {
        for status in every_coloured_status() {
            let bead = Node {
                status: status.clone(),
                ..a_bead()
            };
            let facts = painted(&bead, 44, 24).row(3);

            let word = run_saying(&facts, &phrase::status_word(&status));
            assert_eq!(
                word.style.fg,
                status_style(&status).fg,
                "{status:?}: {facts:?}"
            );
            assert_eq!(
                run_saying(&facts, "P2 · task · kim").style.fg,
                palette::PAGE.fg,
                "{status:?}: {facts:?}"
            );
        }
    }

    /// A related bead's glyph is the same glyph the forest and the head of
    /// the window paint, and it takes the same colour — or, for an open one,
    /// the brightness of the row it sits on, which on the page is the page's.
    #[test]
    fn a_related_beads_glyph_is_painted_the_colour_of_its_status() {
        let painted = painted(&a_bead(), 44, 27);
        let depends_on = painted.row(18);
        let blocks = painted.row(24);

        assert_eq!(
            run_saying(&depends_on, "✓").style.fg,
            status_style(&Status::Closed).fg,
            "{depends_on:?}"
        );
        assert_eq!(
            run_saying(&blocks, "○").style.fg,
            palette::PAGE.fg,
            "{blocks:?}"
        );
    }

    /// `bd show` dims a closed related bead's id and title to the grey it
    /// dims a finished row to, and leaves the arrow alone; an open one is
    /// the page's, as a row nobody is on is the forest's middle rung.
    #[test]
    fn a_closed_related_bead_is_dimmed_as_bd_show_dims_one() {
        let painted = painted(&a_bead(), 44, 27);
        let depends_on = painted.row(18);
        let blocks = painted.row(24);

        assert_eq!(
            run_saying(&depends_on, "dun-7.3  lay the feeder cable")
                .style
                .fg,
            palette::TIER_FINISHED.fg,
            "{depends_on:?}"
        );
        assert_eq!(
            run_saying(&depends_on, "→").style.fg,
            Some(Color::Reset),
            "the arrow says the edge, not the state: {depends_on:?}"
        );
        assert_eq!(
            run_saying(&blocks, "dun-7.4  file the licence").style.fg,
            palette::PAGE.fg,
            "{blocks:?}"
        );
    }

    /// `bd show` prints a section heading bold and in no colour, and the
    /// window draws it as `bd show` does.
    #[test]
    fn a_heading_is_bold_and_no_colour_as_bd_show_prints_one() {
        let heading = run_saying(&painted(&a_bead(), 44, 27).row(6), DESCRIPTION);

        assert!(
            heading.style.add_modifier.contains(Modifier::BOLD),
            "{heading:?}"
        );
        assert_eq!(heading.style.fg, Some(Color::Reset), "{heading:?}");
    }

    /// Colour is the second channel and never the only one: the glyph and
    /// the status word say the status, so a terminal that drops colour loses
    /// nothing on either the bead's own rows or a related bead's.
    #[test]
    fn nothing_in_the_window_is_told_apart_by_colour_alone() {
        for status in every_coloured_status().into_iter().chain([Status::Open]) {
            let bead = Node {
                status: status.clone(),
                depends_on: vec![related(
                    "dun-7.3",
                    Edge::Blocks,
                    status.clone(),
                    "the cable",
                )],
                ..a_bead()
            };
            let rows = painted(&bead, 44, 24).rows();
            let glyph = status_glyph(&status).to_string();

            assert!(
                rows[2].contains(&glyph),
                "{status:?} lost its glyph: {rows:#?}"
            );
            assert!(
                rows[3].contains(&phrase::status_word(&status)),
                "{status:?} lost its word: {rows:#?}"
            );
            assert!(
                rows[18].contains(&format!("→ {glyph} dun-7.3")),
                "{status:?} lost its glyph on a related row: {rows:#?}"
            );
        }
    }

    /// Weight is the whole of the window's emphasis, so what carries one is
    /// the list of things the reader is meant to navigate by: the border
    /// title, and the name of each section. Nothing else in the window takes it —
    /// the bead's own title stands out by being the row the window opens on
    /// rather than by a treatment.
    #[test]
    fn what_the_window_draws_at_a_weight_is_its_title_and_its_section_names() {
        let bead = a_bead();
        let painted = painted(&bead, 44, 27);

        let own: Vec<String> = said_where(&painted, |run| {
            run.style.add_modifier.contains(Modifier::BOLD)
        });

        assert_eq!(
            own,
            vec![
                bead.id.clone(),
                DESCRIPTION.to_string(),
                NOTES.to_string(),
                PARENT.to_string(),
                DEPENDS_ON.to_string(),
                CHILDREN.to_string(),
                BLOCKS.to_string(),
            ],
            "{painted:?}"
        );
    }

    /// And what the window colours is what it quotes: `bd`'s own hue for a
    /// status, its blue for an id, its grey for a bead that is finished, and
    /// the one fact `bd` cannot say, which is that an agent is here. Its own
    /// words — the title, the prose, the name of a bead that is still going —
    /// are the terminal's foreground and no tone at all, so the day the page
    /// takes a tone of its own again this list is where it turns up.
    #[test]
    fn the_only_tones_the_window_draws_are_the_ones_it_quotes() {
        let painted = painted(&a_bead(), 44, 27);

        let toned: Vec<String> = said_where(&painted, |run| run.style.fg != Some(Color::Reset));

        assert_eq!(
            toned,
            vec![
                "◐".to_string(),
                "dun-7.1".to_string(),
                phrase::status_word(&Status::InProgress),
                "◍ lifting the mast · working".to_string(),
                "◐".to_string(),
                "✓".to_string(),
                "dun-7.3  lay the feeder cable".to_string(),
            ],
            "{painted:?}"
        );
    }

    /// The page is the terminal's own foreground, as the head above it is:
    /// the prose, and a related bead's id and title. The window spends no
    /// brightness at all, so a reader who learned in the forest that a dim
    /// row is one nobody is on does not then meet a page that is entirely
    /// dim.
    #[test]
    fn the_page_is_drawn_at_the_terminals_own_foreground_as_the_head_is() {
        let painted = painted(&a_bead(), 44, 27);

        for (y, said) in [
            (7, "Point it at the new bird."),
            (12, "The crane is booked for Tuesday."),
            (15, "dun-7  lift the ground station"),
        ] {
            let run = run_saying(&painted.row(y), said);
            assert_eq!(run.style.fg, Some(Color::Reset), "{said}: {run:?}");
        }
    }

    /// Blue means a bead you can go to. An id the forest draws takes `bd`'s
    /// own blue for an id; one it draws nowhere keeps the page's tone, so a
    /// reader sees which rows `Tab` will stop on before they press it.
    #[test]
    fn a_related_beads_id_is_blue_only_where_the_forest_can_be_gone_to_it() {
        let painted = painted_where(&a_bead(), 44, 27, &only("dun-7"));

        let drawn = painted.row(15);
        assert_eq!(
            run_saying(&drawn, "dun-7").style.fg,
            palette::IDENTITY.fg,
            "the id of a bead the forest draws: {drawn:?}"
        );
        assert_eq!(
            run_saying(&drawn, "lift the ground station").style.fg,
            palette::PAGE.fg,
            "the title beside it: {drawn:?}"
        );

        let undrawn = painted.row(24);
        assert_eq!(
            run_saying(&undrawn, "dun-7.4").style.fg,
            palette::PAGE.fg,
            "the id of a bead the forest draws nowhere: {undrawn:?}"
        );
    }

    /// Both things are true of a closed bead the forest draws, and the row
    /// says both: the finished tier on its title, as a finished row of the
    /// forest has, and the blue on its id.
    #[test]
    fn a_closed_bead_the_forest_draws_is_finished_toned_with_a_blue_id() {
        let drawn = painted_where(&a_bead(), 44, 27, &only("dun-7.3")).row(18);

        assert_eq!(
            run_saying(&drawn, "dun-7.3").style.fg,
            palette::IDENTITY.fg,
            "{drawn:?}"
        );
        assert_eq!(
            run_saying(&drawn, "lay the feeder cable").style.fg,
            palette::TIER_FINISHED.fg,
            "{drawn:?}"
        );
    }

    /// A row for a bead the forest draws nowhere is the row it always was,
    /// span for span. Two spans of one style are drawn exactly as the one
    /// span they came from, so the screen cannot say whether a row was split
    /// and the spans are the only place the question is answered.
    #[test]
    fn a_row_the_forest_cannot_be_gone_to_says_its_id_and_its_title_in_one_span() {
        let bead = a_bead();
        let page = said(
            &bead,
            Describing::Description,
            Unread::Nothing,
            &[],
            &[],
            None,
            60,
            60,
            &nothing_followable,
        );

        assert_eq!(
            page.rows[page.related[0]],
            vec![
                Span::raw(indent()),
                Span::styled(format!("{UP} "), palette::STRUCTURE),
                Span::styled("◐", status_style(&Status::InProgress)),
                Span::styled(" dun-7  lift the ground station", Style::new()),
            ]
        );
    }

    /// Emphasis in the prose is by weight, not by white: a bold word keeps
    /// the page's tone under its modifier, and a code span keeps the colour
    /// markdown gives it.
    #[test]
    fn emphasis_in_the_prose_is_by_weight_and_a_code_span_by_its_own_colour() {
        let bead = Node {
            row: Printed::saying(
                "Point it at the **new** bird, `now`.\n\nThe old one is gone.",
                NOTED,
            ),
            ..a_bead()
        };
        let prose = painted(&bead, 44, 24).row(7);

        let bold = run_saying(&prose, "new");
        assert!(
            bold.style.add_modifier.contains(Modifier::BOLD),
            "{prose:?}"
        );
        assert_eq!(bold.style.fg, palette::PAGE.fg, "{prose:?}");
        assert_eq!(
            run_saying(&prose, "now").style.fg,
            Some(Color::Cyan),
            "{prose:?}"
        );
    }

    /// Everything can be followed, for the ring tests that are about stepping
    /// rather than about skipping.
    fn all(_at: usize) -> bool {
        true
    }

    /// The order the window draws them in, which is `bd show`'s: the parent,
    /// then what it waits on, then its children, then what waits on it.
    #[test]
    fn the_beads_a_bead_names_are_listed_in_the_order_the_window_draws_them() {
        assert_eq!(
            super::related(&a_bead(), &[])
                .iter()
                .map(|it| it.id.as_str())
                .collect::<Vec<_>>(),
            vec!["dun-7", "dun-7.3", "dun-7.1.1", "dun-7.4"]
        );
    }

    /// The ordinals the window keeps are into that list, so the row each one
    /// is drawn on has to come back in the same order. Two statements of one
    /// order is what this stops drifting apart.
    #[test]
    fn the_rows_the_page_reports_are_the_beads_it_names_in_that_order() {
        let bead = a_bead();
        let page = said(
            &bead,
            Describing::Description,
            Unread::Nothing,
            &[],
            &[],
            None,
            60,
            60,
            &nothing_followable,
        );

        assert_eq!(
            page.related.len(),
            super::related(&bead, &[]).len(),
            "a row for each bead named"
        );
        // Read the row and check it says the bead of the same ordinal, rather
        // than searching the list for whichever id the row contains: `dun-7`
        // is inside `dun-7.3`, so a search finds the parent on every row and
        // an order that had drifted would still line up.
        for (at, named) in super::related(&bead, &[]).iter().enumerate() {
            let said: String = page.rows[page.related[at]]
                .iter()
                .map(|span| span.content.as_ref())
                .collect();
            assert!(
                said.contains(named.id.as_str()),
                "the row reported for {} says {said:?}",
                named.id
            );
        }
    }

    /// A step from nowhere lands where one coming round from off the end
    /// would, so the first press does what a reader reading downwards means
    /// by it.
    #[test]
    fn a_first_step_lands_on_the_first_bead_the_page_names() {
        assert_eq!(stepped(None, 3, Step::Forward, all), Some(0));
    }

    #[test]
    fn stepping_past_the_last_comes_round_to_the_first() {
        assert_eq!(stepped(Some(2), 3, Step::Forward, all), Some(0));
    }

    #[test]
    fn a_step_moves_one_bead_at_a_time() {
        assert_eq!(stepped(Some(0), 3, Step::Forward, all), Some(1));
        assert_eq!(stepped(Some(1), 3, Step::Forward, all), Some(2));
    }

    /// A step back from the first comes round to the last, as `Shift+Tab`
    /// does wherever a page keeps a focus order.
    #[test]
    fn stepping_back_from_the_first_comes_round_to_the_last() {
        assert_eq!(stepped(Some(0), 3, Step::Back, all), Some(2));
    }

    #[test]
    fn a_step_back_moves_one_bead_at_a_time() {
        assert_eq!(stepped(Some(2), 3, Step::Back, all), Some(1));
        assert_eq!(stepped(Some(1), 3, Step::Back, all), Some(0));
    }

    /// A step back from nowhere lands where one coming round from off the
    /// start would, on the last.
    #[test]
    fn a_first_step_back_lands_on_the_last_bead_the_page_names() {
        assert_eq!(stepped(None, 3, Step::Back, all), Some(2));
    }

    #[test]
    fn a_step_back_passes_over_a_bead_the_forest_cannot_go_to() {
        let only_the_first = |at: usize| at == 0;

        assert_eq!(stepped(None, 3, Step::Back, only_the_first), Some(0));
        assert_eq!(stepped(Some(2), 3, Step::Back, only_the_first), Some(0));
    }

    /// A bead the forest cannot take the reader to is drawn and says so, and
    /// the ring passes over it: a ring anyone can see is an Enter that goes
    /// somewhere.
    #[test]
    fn a_bead_the_forest_cannot_go_to_is_stepped_over() {
        let only_the_last = |at: usize| at == 2;

        assert_eq!(stepped(None, 3, Step::Forward, only_the_last), Some(2));
        assert_eq!(stepped(Some(2), 3, Step::Forward, only_the_last), Some(2));
        assert_eq!(stepped(Some(0), 3, Step::Forward, only_the_last), Some(2));
    }

    /// Where none of them can be followed the ring never comes up, which is
    /// also the answer for a bead that names none at all.
    #[test]
    fn a_bead_with_nowhere_to_go_has_no_ring() {
        assert_eq!(stepped(None, 3, Step::Forward, |_| false), None);
        assert_eq!(stepped(None, 0, Step::Forward, all), None);
        assert_eq!(stepped(Some(1), 0, Step::Forward, all), None);
    }

    /// The row the window is on is drawn the way the forest draws the row its
    /// own selection is on, so one reverse means one thing on this screen.
    #[test]
    fn the_bead_the_window_is_on_is_drawn_as_a_selected_row_is() {
        let bead = a_bead();
        let mut view = Show::default();
        view.go_to("dun-7");

        // Found by what the row says rather than by its number: the window is
        // centred, so a page row and a screen row are not the same count.
        let reversed = |said: &str, view: &mut Show| {
            Painted::drawn_by(60, 27, |frame| {
                show(
                    frame,
                    frame.area(),
                    &bead,
                    Describing::Description,
                    Unread::Nothing,
                    &[],
                    &[],
                    None,
                    view,
                    &everything_followable,
                )
            })
            .rows()
            .iter()
            .enumerate()
            .find(|(_, row)| row.contains(said))
            .map(|(at, _)| at)
            .map(|at| {
                Painted::drawn_by(60, 27, |frame| {
                    show(
                        frame,
                        frame.area(),
                        &bead,
                        Describing::Description,
                        Unread::Nothing,
                        &[],
                        &[],
                        None,
                        view,
                        &everything_followable,
                    )
                })
                .row(at)
                .iter()
                .any(|run| run.style.add_modifier.contains(Modifier::REVERSED))
            })
            .unwrap_or_else(|| panic!("{said:?} is drawn"))
        };

        assert!(
            reversed("lift the ground station", &mut view),
            "the bead the window is on is not drawn as the selected row is"
        );
        assert!(
            !reversed("file the licence", &mut view),
            "a bead the window is not on is drawn as selected"
        );
    }

    /// Each section that names beads says what ties them to the bead, where
    /// the section starts, and the rows its beads are drawn on, which
    /// together are every row a bead named is drawn on.
    #[test]
    fn a_section_naming_beads_says_what_ties_them_and_where_they_are_drawn() {
        let bead = a_bead();
        let page = said(
            &bead,
            Describing::Description,
            Unread::Nothing,
            &[],
            &[],
            None,
            58,
            60,
            &nothing_followable,
        );

        let ties: Vec<Ties> = page.tied.iter().map(|tied| tied.ties).collect();
        assert_eq!(
            ties,
            [Ties::Parent, Ties::DependsOn, Ties::Children, Ties::Blocks]
        );
        for tied in &page.tied {
            assert!(page.rows[tied.from].is_empty(), "{tied:?}");
            assert_eq!(tied.from + 2, tied.beads.start, "{tied:?}");
        }
        let rows: Vec<usize> = page
            .tied
            .iter()
            .flat_map(|tied| tied.beads.clone())
            .collect();
        assert_eq!(rows, page.related);
    }

    /// Each child is a row under `bd show`'s heading and behind its arrow.
    #[test]
    fn a_beads_children_are_listed_under_bd_shows_heading() {
        let bead = a_bead();
        let page = said(
            &bead,
            Describing::Description,
            Unread::Nothing,
            &[],
            &[],
            None,
            58,
            60,
            &nothing_followable,
        );
        let said: Vec<String> = page
            .rows
            .iter()
            .map(|row| row.iter().map(|span| span.content.as_ref()).collect())
            .collect();

        let heading = said
            .iter()
            .position(|row| row.trim() == CHILDREN)
            .expect("a heading over the children");
        assert!(
            said[heading + 1].contains("↳ ○ dun-7.1.1  align the feed horn"),
            "{said:?}"
        );
    }

    /// A bead nothing hangs under has no section for its children, rather
    /// than a heading over nothing.
    #[test]
    fn a_bead_with_no_children_has_no_section_for_them() {
        let bead = Node {
            children: Vec::new(),
            ..a_bead()
        };
        let page = said(
            &bead,
            Describing::Description,
            Unread::Nothing,
            &[],
            &[],
            None,
            58,
            60,
            &nothing_followable,
        );

        assert!(
            !page.tied.iter().any(|tied| tied.ties == Ties::Children),
            "{:?}",
            page.tied
        );
        assert!(
            !page
                .rows
                .iter()
                .any(|row| row.iter().any(|span| span.content.trim() == CHILDREN)),
            "a heading over nothing"
        );
    }

    /// A ring nobody can see is a ring the reader has lost: stepping on to a
    /// bead below what the window has room for scrolls it into view.
    #[test]
    fn stepping_on_to_a_bead_below_the_window_brings_it_into_view() {
        let bead = a_bead();
        let mut view = Show::default();
        let page = said(
            &bead,
            Describing::Description,
            Unread::Nothing,
            &[],
            &[],
            None,
            58,
            60,
            &nothing_followable,
        );
        let last = *page.related.last().expect("a bead names beads");

        view.go_to("dun-7.4");
        let drawn = drawn_where(&bead, None, &mut view, 60, 8, &everything_followable);

        assert!(
            drawn
                .iter()
                .any(|row| row.contains(&super::related(&bead, &[])[2].id)),
            "the bead the window is on is off the page it drew: {drawn:#?}"
        );
        assert!(
            last + 2 > drawn.len(),
            "a window with room for the whole bead does not test scrolling"
        );
    }

    /// The window scrolled to a row, with `room` rows to draw in and `total`
    /// rows of bead to draw — the state a frame leaves behind it.
    fn looking(from: usize, room: usize, total: usize) -> Show {
        let mut view = Show::default();
        view.fit(total, room);
        view.from = from;
        view
    }

    /// The ring is brought back only where none of the rows it was drawn
    /// across is inside the window, and bringing it back reveals it on the
    /// next frame.
    #[test]
    fn the_ring_is_brought_back_only_from_out_of_view() {
        let brought_back = |rows: (usize, usize)| {
            let mut view = looking(10, 8, 40);
            view.ring_rows = Some(rows);
            let back = view.bring_back_the_ring();
            assert_eq!(view.moved, back, "{rows:?}");
            back
        };

        assert!(!brought_back((10, 10)), "on the window's top row");
        assert!(!brought_back((17, 17)), "on the window's bottom row");
        assert!(!brought_back((8, 10)), "running on into the window");
        assert!(brought_back((9, 9)), "just above the window");
        assert!(brought_back((18, 18)), "just below the window");
    }

    /// Scrolling up to a row above the window puts that row at the top and
    /// goes no further: a jump that overshot would move the reader past the
    /// thing they asked to see.
    #[test]
    fn a_row_above_the_window_is_brought_to_its_top() {
        let mut view = looking(10, 5, 40);

        view.reveal(3);

        assert_eq!(view.from, 3);
    }

    /// Scrolling down puts it on the last row there is room for, so the rows
    /// a reader has just read stay on the screen above it.
    #[test]
    fn a_row_below_the_window_is_brought_to_its_foot() {
        let mut view = looking(0, 5, 40);

        view.reveal(9);

        assert_eq!(view.from, 5, "row 9 is the last of rows 5 to 9");
    }

    /// The row one past the last drawn is below the window; the last drawn is
    /// not. The boundary is where an off-by-one lives, and either side of it
    /// is one row of scroll.
    #[test]
    fn the_last_row_the_window_draws_is_not_below_it() {
        let mut already = looking(0, 5, 40);
        already.reveal(4);
        assert_eq!(already.from, 0, "row 4 is the last of rows 0 to 4");

        let mut just_past = looking(0, 5, 40);
        just_past.reveal(5);
        assert_eq!(just_past.from, 1);
    }

    /// The first row the window draws is not above it either, which is the
    /// same boundary at the other end.
    #[test]
    fn the_first_row_the_window_draws_is_not_above_it() {
        let mut already = looking(3, 5, 40);
        already.reveal(3);
        assert_eq!(already.from, 3);

        let mut just_before = looking(3, 5, 40);
        just_before.reveal(2);
        assert_eq!(just_before.from, 2);
    }

    /// A window with no room to draw in has nowhere to bring a row, and the
    /// arithmetic that would run there subtracts a room of nothing from a row
    /// and scrolls to one past it.
    #[test]
    fn a_window_with_no_room_scrolls_nowhere() {
        let mut view = looking(0, 0, 40);

        view.reveal(9);

        assert_eq!(view.from, 0);
    }

    /// Somewhere a badge can take a reader, in the invented vocabulary the
    /// fixtures share.
    const SOMEWHERE: &str = "https://example.invalid/dunwich/12";

    /// A bead the forest row has something to say about in every cell it
    /// has: a linked badge and an unlinked one, two anomalies, and an agent
    /// the join inferred rather than confirmed.
    fn a_busy_bead() -> Node {
        Node {
            badges: vec![
                Badged {
                    key: "pr".to_string(),
                    text: "⇢ #12".to_string(),
                    short: None,
                    link: Some(SOMEWHERE.to_string()),
                    colour: None,
                    drawn_on: DrawnOn::Own,
                },
                Badged {
                    key: "waiting".to_string(),
                    text: "⏸ waiting".to_string(),
                    short: None,
                    link: None,
                    colour: None,
                    drawn_on: DrawnOn::Own,
                },
            ],
            anomalies: vec![Anomaly::StaleClaim { days: 58 }, Anomaly::StalePane],
            agent: Some(AgentRef {
                pane: key("w:p1"),
                pane_status: PaneStatus::Working,
                title: Some("lifting the mast".to_string()),
                source: JoinSource::DisplayAgent,
                agent_session: None,
            }),
            labels: vec!["mast".to_string(), "weather".to_string()],
            created_by: Some("Mira Vance".to_string()),
            assignee: Some("Rowan Ash".to_string()),
            created_at: when("2026-03-14"),
            updated_at: when("2026-03-16"),
            started_at: when("2026-03-15"),
            ..a_bead()
        }
    }

    /// The head: the rows between the blank one the window opens on and the
    /// blank one that opens the first section, without the border either
    /// side of them.
    fn head_of(drawn: &[String]) -> Vec<String> {
        drawn
            .iter()
            .skip(2)
            .map(|row| {
                row.split_once('│')
                    .map_or("", |(_, inside)| inside)
                    .trim_end_matches('│')
                    .trim_end()
                    .to_string()
            })
            .take_while(|row| !row.is_empty())
            .collect()
    }

    /// Every symbol the window drew, escapes and all.
    fn symbols_of(node: &Node, width: u16, height: u16) -> String {
        symbols_describing(node, Describing::Description, width, height)
    }

    fn symbols_describing(node: &Node, describing: Describing, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("a test backend");
        terminal
            .draw(|frame| {
                show(
                    frame,
                    frame.area(),
                    node,
                    describing,
                    Unread::Nothing,
                    &[],
                    &[],
                    None,
                    &mut Show::default(),
                    &nothing_followable,
                );
            })
            .expect("a draw into memory");
        symbols(terminal.backend().buffer())
    }

    /// `bdi-0d4p`: the head is the forest row unfolded, so everything the row
    /// says about a bead the window says at its whole width — the agent with
    /// its state and the join's caveat, each anomaly on a row of its own, the
    /// badges on one row, and the fraction under them.
    ///
    /// And beside them the facts the row has no width to carry: the labels
    /// on a row of their own under the name, the owner and the assignee by name, and
    /// the dates on two rows of their own under the facts. This is what
    /// fixes their order, which is the one `design.md` lists.
    #[test]
    fn the_head_says_what_the_forest_row_says() {
        let drawn = drawn_with(
            &a_busy_bead(),
            Some(Progress {
                finished: 3,
                total: 7,
            }),
            &mut Show::default(),
            90,
            24,
        );

        assert_eq!(
            head_of(&drawn),
            vec![
                " ◐ dun-7.1  re-point the dish",
                "   mast, weather",
                "   in_progress · P2 · task · Mira Vance · assignee Rowan Ash",
                "   created 2026-03-14 · updated 2026-03-16",
                "   started 2026-03-15",
                "   ◍ lifting the mast · working · inferred, not confirmed",
                "   ⚠ claimed · untouched for 58 days",
                "   ⚠ closed · its pane is still open",
                "   ⇢ #12  ⏸ waiting",
                "   3/7",
            ],
            "{drawn:#?}"
        );
    }

    /// Each agent watching the bead besides its claim is named under the
    /// claim by what herdr reports of it, as an unattributed pane is. One
    /// herdr reports in no pane has nothing to name it by, so it is counted.
    #[test]
    fn the_head_names_the_agents_watching_the_bead_under_its_claim() {
        let watched = Node {
            watching: Watching::Known {
                agents: vec![WatchingAgent {
                    agent: "claude".to_string(),
                    display_agent: Some("ferry crew".to_string()),
                    caption: Some("coiling rope".to_string()),
                }],
                unreported: 1,
            },
            ..a_busy_bead()
        };

        let drawn = drawn_with(&watched, None, &mut Show::default(), 90, 24);

        let head = head_of(&drawn);
        let claim = head
            .iter()
            .position(|row| row.contains(row::AGENT))
            .expect("the claim is said");
        assert_eq!(
            head[claim + 1..claim + 3],
            [
                "   ◉ watched by ferry crew · coiling rope",
                "   ◉ watched by 1 agent herdr reports in no pane",
            ],
            "{drawn:#?}"
        );
        assert!(
            drawn.iter().all(|row| !row.contains("w:p")),
            "no pane is named by its id: {drawn:#?}"
        );
    }

    #[test]
    fn the_head_says_who_watches_is_unknown_where_nothing_could_say() {
        let unknown = Node {
            watching: Watching::Unknown,
            ..a_busy_bead()
        };

        let drawn = drawn_with(&unknown, None, &mut Show::default(), 90, 24);

        let head = head_of(&drawn);
        assert!(
            head.contains(&"   who watches it is unknown".to_string()),
            "{drawn:#?}"
        );
        assert!(
            drawn.iter().all(|row| !row.contains(row::WATCHED)),
            "{drawn:#?}"
        );
    }

    /// `bdi-pxmz`: the name is what the reader opened the window on, so no
    /// number of labels pushes it off the end of its row. The labels take a
    /// row of their own under it.
    #[test]
    fn the_labels_never_cost_the_head_its_name() {
        let labelled = Node {
            labels: vec![
                "needs-design".to_string(),
                "needs-review".to_string(),
                "blocked-on-human".to_string(),
            ],
            ..a_bead()
        };

        for width in [44, 60, 90] {
            let drawn = drawn_with(&labelled, None, &mut Show::default(), width, 24);

            assert_eq!(
                head_of(&drawn).first().map(String::as_str),
                Some(" ◐ dun-7.1  re-point the dish"),
                "{width} columns lost the name: {drawn:#?}"
            );
        }
    }

    /// A badge that opens somewhere from the forest row opens there from the
    /// window too: a reader who opened the bead to read it in full should not
    /// have to close it again to follow what it points at.
    #[test]
    fn a_badge_the_forest_links_is_a_link_in_the_head() {
        let said = symbols_of(&a_busy_bead(), 90, 24);

        assert!(
            said.contains(
                &hyperlink("⇢ #12", SOMEWHERE).expect("this vocabulary holds no control character")
            ),
            "the badge opens nowhere from the window: {said:?}"
        );
    }

    // ---- the bead's A2UI surface ------------------------------------------

    /// A surface for `a_bead`: a Text with markdown, a CheckBox an earlier
    /// reader ticked, and an Image, which the terminal draws as a line
    /// holding a link.
    const SURFACE: &str = r#"{"version":"1.0","createSurface":{
        "surfaceId":"dun-7.1",
        "catalogId":"https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
        "components":[
            {"id":"root","component":"Column","children":["ask","dawn","mount"]},
            {"id":"ask","component":"Text","text":"Re-point it **tonight**?"},
            {"id":"dawn","component":"CheckBox","label":"Wait for dawn","value":{"@path":"/dawn"}},
            {"id":"mount","component":"Image","url":"https://dishes.example.org/mount.png","description":"The mount"}
        ],
        "dataModel":{"dawn":true}}}"#;

    const MOUNT: &str = "https://dishes.example.org/mount.png";

    /// The rows from `DESCRIPTION` down to the blank over `NOTES`, from the
    /// window's left border to the end of what each row says.
    fn description_section(rows: &[String]) -> Vec<String> {
        let from = rows
            .iter()
            .position(|row| row.contains("DESCRIPTION"))
            .expect("a description section");
        let to = rows
            .iter()
            .position(|row| row.contains("NOTES"))
            .expect("a notes section");
        rows[from..to - 1]
            .iter()
            .map(|row| {
                let inside = &row[row.find('│').expect("a row inside the window")..];
                inside
                    .trim_end()
                    .trim_end_matches('│')
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    fn section_describing(describing: Describing) -> Vec<String> {
        section_of(&a_bead(), describing)
    }

    fn section_of(node: &Node, describing: Describing) -> Vec<String> {
        let rows = drawn_describing(
            node,
            describing,
            None,
            &mut Show::default(),
            90,
            40,
            &nothing_followable,
        );
        description_section(&rows)
    }

    /// `a_bead`, saying `said`.
    fn a_marked_bead(said: &str) -> Node {
        Node {
            row: Printed::saying(said, NOTED),
            ..a_bead()
        }
    }

    /// `SAID`, with a part between marker lines for `SURFACE` to replace.
    const MARKED: &str = "Point it at the new bird.\n\n  <!-- a2ui -->\n\
                          Re-point it tonight, or wait for dawn?\n<!-- /a2ui -->\n\n\
                          The old one is gone.";

    const SURFACE_ROWS: [&str; 6] = [
        "│   the bead's A2UI surface",
        "│   Re-point it tonight?",
        "│",
        "│   ☑ Wait for dawn",
        "│",
        "│   ▣ The mount https://dishes.example.org/mount.png",
    ];

    /// The surface is drawn under the description, after a line saying it
    /// is the surface. The sections around it are drawn as they always are.
    #[test]
    fn a_beads_surface_is_drawn_under_its_description() {
        let mut wanted = vec![
            "│ DESCRIPTION",
            "│   Point it at the new bird.",
            "│",
            "│   The old one is gone.",
            "│",
        ];
        wanted.extend(SURFACE_ROWS);
        assert_eq!(
            section_describing(Describing::Surface(SURFACE, Pictures::NONE, None, "")),
            wanted
        );
    }

    /// The part of the description its marker lines mark is left out where
    /// the surface is drawn, and the line over the surface says so.
    #[test]
    fn a_beads_surface_takes_the_place_of_the_part_its_description_marks() {
        let mut wanted = vec![
            "│ DESCRIPTION",
            "│   Point it at the new bird.",
            "│",
            "│   The old one is gone.",
            "│",
            "│   the bead's A2UI surface, in place of part of its description",
        ];
        wanted.extend(&SURFACE_ROWS[1..]);
        assert_eq!(
            section_of(
                &a_marked_bead(MARKED),
                Describing::Surface(SURFACE, Pictures::NONE, None, "")
            ),
            wanted
        );
    }

    /// A description marked whole leaves nothing above the surface.
    #[test]
    fn a_surface_replacing_the_whole_description_is_all_the_section_draws() {
        let whole = "<!-- a2ui -->\nRe-point it tonight, or wait for dawn?\n<!-- /a2ui -->";
        let mut wanted = vec![
            "│ DESCRIPTION",
            "│   the bead's A2UI surface, in place of part of its description",
        ];
        wanted.extend(&SURFACE_ROWS[1..]);
        assert_eq!(
            section_of(
                &a_marked_bead(whole),
                Describing::Surface(SURFACE, Pictures::NONE, None, "")
            ),
            wanted
        );
    }

    /// A surface that draws no rows, such as a list over an empty array, is
    /// still what its author made of the marked part, so that part stays
    /// out.
    #[test]
    fn a_surface_drawing_no_rows_still_takes_the_place_of_the_marked_part() {
        let empty = r#"{"version":"1.0","createSurface":{
            "surfaceId":"dun-7.1",
            "catalogId":"https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components":[
                {"id":"root","component":"List","children":{"path":"/asks","componentId":"ask"}},
                {"id":"ask","component":"Text","text":{"@path":"name"}}
            ],
            "dataModel":{"asks":[]}}}"#;
        assert_eq!(
            section_of(
                &a_marked_bead(MARKED),
                Describing::Surface(empty, Pictures::NONE, None, "")
            ),
            [
                "│ DESCRIPTION",
                "│   Point it at the new bird.",
                "│",
                "│   The old one is gone.",
                "│",
                "│   the bead's A2UI surface, in place of part of its description",
            ]
        );
    }

    /// A surface the terminal cannot draw falls back to the description,
    /// with one line saying why, which names what the surface itself named.
    #[test]
    fn a_surface_the_terminal_cannot_draw_falls_back_to_the_description_saying_why() {
        let gauged = SURFACE.replace(r#""component":"CheckBox""#, r#""component":"TideGauge""#);
        assert_eq!(
            section_describing(Describing::Surface(&gauged, Pictures::NONE, None, "")),
            [
                "│ DESCRIPTION",
                "│   the A2UI surface is not drawn: it uses “TideGauge”, a component bdi does not",
                "│   draw",
                "│   Point it at the new bird.",
                "│",
                "│   The old one is gone.",
            ]
        );
    }

    /// A surface written for another bead is not this bead's to draw.
    #[test]
    fn a_surface_written_for_another_bead_falls_back_naming_that_bead() {
        let elsewhere = SURFACE.replace("dun-7.1", "dun-7.4");
        assert_eq!(
            section_describing(Describing::Surface(&elsewhere, Pictures::NONE, None, ""))[1],
            "│   the A2UI surface is not drawn: it was written for “dun-7.4”, not this bead"
        );
    }

    /// Wherever the surface is not drawn, the part the description marks is
    /// drawn, and only its marker lines are left out.
    #[test]
    fn a_description_drawn_without_its_surface_leaves_out_only_its_marker_lines() {
        let elsewhere = SURFACE.replace("dun-7.1", "dun-7.4");
        for describing in [
            Describing::Description,
            Describing::Surface(&elsewhere, Pictures::NONE, None, ""),
        ] {
            let section = section_of(&a_marked_bead(MARKED), describing);
            assert_eq!(
                section[section.len() - 5..],
                [
                    "│   Point it at the new bird.",
                    "│",
                    "│   Re-point it tonight, or wait for dawn?",
                    "│",
                    "│   The old one is gone.",
                ],
                "{describing:?}"
            );
        }
    }

    /// The image's URL is a link the terminal can open, as a badge's is.
    #[test]
    fn an_images_url_is_a_link_in_the_window() {
        let said = symbols_describing(
            &a_bead(),
            Describing::Surface(SURFACE, Pictures::NONE, None, ""),
            90,
            40,
        );
        assert!(
            said.contains(
                &hyperlink(MOUNT, MOUNT).expect("this vocabulary holds no control character")
            ),
            "the image opens nowhere from the window: {said:?}"
        );
    }

    /// A surface is read from the key the config names, and from no other.
    #[test]
    fn a_surface_is_read_only_from_the_key_the_config_names() {
        let bead = Node {
            metadata: [("a2ui_surface".to_string(), SURFACE.to_string())].into(),
            ..a_bead()
        };
        assert_eq!(surface_of(&bead, Some("a2ui_surface")), Some(SURFACE));
        assert_eq!(surface_of(&bead, Some("another_key")), None);
        assert_eq!(surface_of(&bead, None), None);
    }

    /// The convention stores a surface as a JSON string. One written as an
    /// object reads as the same text, and is malformed all the same.
    #[test]
    fn a_surface_stored_as_anything_but_a_string_is_malformed() {
        let bead = Node {
            metadata: [("a2ui_surface".to_string(), SURFACE.to_string())].into(),
            metadata_not_strings: ["a2ui_surface".to_string()].into(),
            project_repo: None,
            ..a_bead()
        };
        let stored = surface_of(&bead, Some("a2ui_surface")).expect("the bead stores a surface");
        assert_eq!(
            crate::view::a2ui::read(stored, &bead.id).err(),
            Some(crate::view::a2ui::Refusal::Malformed)
        );
    }
}
