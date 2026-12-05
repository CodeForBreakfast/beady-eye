//! A surface drawn as rows of the bead window: each component as rows of its
//! own, laid out by the layout components around it. Every Button and input
//! no press reaches is greyed.

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv6Addr;
use std::rc::Rc;

use ratatui::style::Style;
use ratatui::text::Span;
use serde_json::Value;

use super::bound::{text_of, truth_of, Scope};
use super::entered::{editable, shown_moment};
use super::flex::{self, Align, Along, Justify, Placing};
use super::picture::{self, Pictures};
use super::press::{acts, failing, sends, Acts};
use super::{
    Budget, ButtonVariant, Check, Children, Choice, Component, Pressable, Refusal, Surface, Tab,
    Takes, TextVariant, BYTES_A_UNIT,
};
use crate::view::fitted::{columns, head_of, openable, CUT};
use crate::view::markdown::{self, columns_of};
use crate::view::palette;

/// The id A2UI gives the component a surface starts from.
pub(super) const ROOT: &str = "root";

/// The columns between two children drawn side by side.
const BESIDE: usize = 2;

/// The fewest columns a child of a Row is squeezed to beside the others,
/// unless its own width is fewer. The page squeezes a child to its longest
/// word, but a terminal's column narrower than this breaks most of the
/// words it holds, so the window lays the children one under another first.
const LEAST_BESIDE: usize = 12;

/// What marks an image's description, and stands in for the picture where
/// the terminal holds none.
const IMAGE: &str = "▣";

/// What marks a video's link, under its poster where the terminal holds one.
const VIDEO: &str = "▶";

/// What marks an audio player's description and its link.
const AUDIO: &str = "♪";

/// A ticked and an unticked box, for a `CheckBox` and a choice of several.
const TICKED: &str = "☑";
const UNTICKED: &str = "☐";

/// A chosen and an unchosen option, for a choice of one.
const CHOSEN: &str = "◉";
const UNCHOSEN: &str = "○";

/// What an input draws for a value nobody has given it.
const EMPTY: &str = "—";

/// What an obscured field draws for each character of its value.
const OBSCURED: &str = "•";

/// The rule a `Divider` draws, across or down.
const ACROSS: &str = "─";
const DOWN: &str = "│";

/// A `Card`'s corners and sides.
const CARD_TOP: (&str, &str) = ("┌", "┐");
const CARD_FOOT: (&str, &str) = ("└", "┘");
const CARD_SIDES: usize = 4;

/// A `Slider`'s bar: the part of it before the value, the value, and the
/// part after.
const SLID: &str = "━";
const KNOB: &str = "●";
const UNSLID: &str = "─";

/// The most columns a `Slider`'s bar takes.
const BAR: usize = 21;

/// The rule under a `Tabs`' titles: heavy under the tab it shows, and light
/// under the rest.
const SHOWN_TAB: &str = "━";
const OTHER_TAB: &str = "─";

/// The brackets a bordered `Button` is drawn between.
const BUTTON: (&str, &str) = ("[ ", " ]");

/// The rows a surface draws, with the URL each linked span goes to, what
/// places each picture it draws, and the spans each Button a press reaches
/// is drawn as.
#[derive(Debug, Default)]
pub(crate) struct Drawn {
    pub(crate) rows: Vec<Vec<Span<'static>>>,
    /// Which span of which row is a link, and where it goes.
    pub(crate) links: Vec<(usize, usize, String)>,
    /// Which span of which row starts a picture, and what tells the terminal
    /// to place it there.
    pub(crate) placed: Vec<(usize, usize, String)>,
    /// The web address of each Image drawn as its link because the terminal
    /// holds no picture for it.
    pub(crate) wanted: Vec<String>,
    /// Each Button, input, tab's title or Modal a press reaches, in the
    /// order the surface draws them.
    pub(crate) pressable: Vec<DrawnPressable>,
}

/// A Button, input, tab's title or Modal a press reaches, and which span
/// of which row it is drawn as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DrawnPressable {
    pub(crate) pressable: Pressable,
    pub(crate) spans: Vec<(usize, usize)>,
}

/// What a span of a row being laid out is part of.
#[derive(Debug, Clone)]
enum Tag {
    /// A link, to where it goes.
    Link(String),
    /// The Button or input a press reaches, by its place in
    /// `Drawing::pressable`.
    Pressable(usize),
}

/// One row while it is being laid out: its spans, which of them are part
/// of a link, a Button or an input, and the span that starts a picture, with what
/// places it.
#[derive(Debug, Clone, Default)]
struct Row {
    spans: Vec<Span<'static>>,
    tags: Vec<(usize, Tag)>,
    placed: Vec<(usize, String)>,
}

impl Row {
    fn of(spans: Vec<Span<'static>>) -> Self {
        Row {
            spans,
            ..Row::default()
        }
    }

    fn width(&self) -> usize {
        columns(&self.spans)
    }

    /// What drawing the row costs: one, and its text as text is paid for.
    fn cost(&self) -> usize {
        1 + self
            .spans
            .iter()
            .map(|span| span.content.len())
            .sum::<usize>()
            / BYTES_A_UNIT
    }

    /// `label` added to the end of the row as a link to `to`.
    fn linked(&mut self, to: &str, label: Option<String>) {
        if let Some(label) = label {
            self.tags
                .push((self.spans.len(), Tag::Link(to.to_string())));
            self.spans.push(Span::styled(label, palette::LINK));
        }
    }

    /// The row with every span tagged as part of the Button or input
    /// `pressed`.
    /// Each span of the row that no press reaches, from the first such span
    /// that shows something to the last.
    fn unreached(&self) -> Vec<usize> {
        let unreached: Vec<usize> = (0..self.spans.len())
            .filter(|&span| {
                !self
                    .tags
                    .iter()
                    .any(|(at, tag)| *at == span && matches!(tag, Tag::Pressable(_)))
            })
            .collect();
        let shows = |span: &usize| !self.spans[*span].content.trim().is_empty();
        let (Some(&first), Some(&last)) = (
            unreached.iter().find(|span| shows(span)),
            unreached.iter().rev().find(|span| shows(span)),
        ) else {
            return Vec::new();
        };
        unreached
            .into_iter()
            .filter(|span| (first..=last).contains(span))
            .collect()
    }

    fn pressed_as(mut self, pressed: usize) -> Self {
        self.tags
            .extend((0..self.spans.len()).map(|span| (span, Tag::Pressable(pressed))));
        self
    }

    /// The row with `spans` in front of it.
    fn behind(mut self, spans: Vec<Span<'static>>) -> Self {
        let shift = spans.len();
        for (at, _) in &mut self.tags {
            *at += shift;
        }
        for (at, _) in &mut self.placed {
            *at += shift;
        }
        let mut row = spans;
        row.append(&mut self.spans);
        self.spans = row;
        self
    }

    /// The row with `spans` after it.
    fn before(mut self, spans: Vec<Span<'static>>) -> Self {
        self.spans.extend(spans);
        self
    }

    /// The row padded with spaces to `width` columns.
    fn padded(self, width: usize) -> Self {
        let short = width.saturating_sub(self.width());
        if short == 0 {
            self
        } else {
            self.before(vec![Span::raw(" ".repeat(short))])
        }
    }

    /// The row with `tone` laid over every span but a picture's, whose
    /// colour says which picture it is.
    fn toned(mut self, tone: Style) -> Self {
        for span in &mut self.spans {
            if !picture::draws(&span.content) {
                span.style = span.style.patch(tone);
            }
        }
        self
    }
}

/// The widest of `rows`, in columns.
fn widest(rows: &[Row]) -> usize {
    rows.iter().map(Row::width).max().unwrap_or(0)
}

/// What a Text shows where it is drawn: its id, which item of its list
/// template it is drawn for, and the text it resolves to.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Shown {
    pub(super) component: String,
    pub(super) item: Option<usize>,
    pub(super) text: String,
}

impl Surface {
    /// The surface drawn in `width` columns, with no pictures, for a bead
    /// that `takes` an answer from a press or not.
    #[cfg(test)]
    pub(crate) fn drawn(&self, width: usize, takes: Takes) -> Result<Drawn, Refusal> {
        self.drawn_with(width, Pictures::NONE, takes)
    }

    /// The surface drawn in `width` columns, each Image whose picture is
    /// among `pictures` drawn with it, for a bead that `takes` an answer
    /// from a press or not.
    pub(crate) fn drawn_with(
        &self,
        width: usize,
        pictures: &Pictures,
        takes: Takes,
    ) -> Result<Drawn, Refusal> {
        let budget = Budget::new();
        let mut drawing = Drawing::new(self, &budget, pictures, takes);
        let rows = drawing.component(ROOT, &Scope::root(&self.model, &budget), width.max(1));
        if let Some(refusal) = budget.refusal() {
            return Err(refusal);
        }
        let mut drawn = Drawn {
            wanted: drawing.wanted.into_iter().collect(),
            pressable: drawing
                .pressable
                .into_iter()
                .map(|pressable| DrawnPressable {
                    pressable,
                    spans: Vec::new(),
                })
                .collect(),
            ..Drawn::default()
        };
        for (at, row) in rows.into_iter().enumerate() {
            for (span, tag) in row.tags {
                match tag {
                    Tag::Link(to) => drawn.links.push((at, span, to)),
                    Tag::Pressable(pressed) => drawn.pressable[pressed].spans.push((at, span)),
                }
            }
            drawn
                .placed
                .extend(row.placed.into_iter().map(|(span, how)| (at, span, how)));
            drawn.rows.push(row.spans);
        }
        Ok(drawn)
    }

    /// What each Text the surface draws shows, in the order it is drawn.
    #[cfg(test)]
    pub(super) fn shown(&self) -> Vec<Shown> {
        let budget = Budget::new();
        let mut drawing = Drawing::new(self, &budget, Pictures::NONE, Takes::NoAnswer);
        drawing.component(ROOT, &Scope::root(&self.model, &budget), 80);
        drawing.shown
    }

    /// Each Button the surface draws, whether a press reaches it or not, in
    /// the order it is drawn.
    #[cfg(test)]
    pub(super) fn buttons(&self) -> Vec<Pressable> {
        let budget = Budget::new();
        let mut drawing = Drawing::new(self, &budget, Pictures::NONE, Takes::NoAnswer);
        drawing.component(ROOT, &Scope::root(&self.model, &budget), 80);
        drawing.buttons
    }
}

/// One drawing of a surface.
struct Drawing<'a> {
    surface: &'a Surface,
    /// What the drawing has left to spend, which every component, every row
    /// and every text it draws spends.
    budget: &'a Budget,
    /// Whether the bead takes an answer from a press.
    takes: Takes,
    /// Each Button, input, tab's title or Modal a press reaches, in the order
    /// it is drawn.
    pressable: Vec<Pressable>,
    /// The place of the component being drawn, as `Pressable::at` gives it.
    at: Vec<usize>,
    /// The pictures the terminal holds, which the Images naming them draw.
    pictures: &'a Pictures,
    /// The web address of each Image drawn without its picture.
    wanted: BTreeSet<String>,
    /// The message of each check that fails on the component drawn at each
    /// place, keyed by its id and place as `Pressable` gives them.
    failed: BTreeMap<(String, Vec<usize>), Rc<[String]>>,
    #[cfg(test)]
    shown: Vec<Shown>,
    #[cfg(test)]
    buttons: Vec<Pressable>,
}

impl<'a> Drawing<'a> {
    /// The picture at `url`, as rows of `width` columns at most, where the
    /// terminal holds it. Where it does not, the URL is noted as wanted and
    /// nothing is drawn for it.
    fn pictured(&mut self, url: &str, width: usize) -> Vec<Row> {
        let Some(address) = web_address(url) else {
            return Vec::new();
        };
        let Some(held) = self.pictures.held.get(address) else {
            self.wanted.insert(address.to_string());
            return Vec::new();
        };
        let (columns, rows) = picture::sized(*held, width, self.pictures.cell);
        let style = palette::picture(held.id, picture::placement(columns, rows));
        let placed = picture::placed(held.id, columns, rows);
        // Every row places the picture, so a window scrolled past its first
        // row still has it placed.
        picture::placeholders(columns, rows)
            .into_iter()
            .map(|cells| {
                let mut row = Row::of(vec![Span::styled(cells, style)]);
                row.placed.push((0, placed.clone()));
                row
            })
            .collect()
    }

    fn new(surface: &'a Surface, budget: &'a Budget, pictures: &'a Pictures, takes: Takes) -> Self {
        Drawing {
            surface,
            budget,
            takes,
            pressable: Vec::new(),
            at: Vec::new(),
            pictures,
            wanted: BTreeSet::new(),
            failed: BTreeMap::new(),
            #[cfg(test)]
            shown: Vec::new(),
            #[cfg(test)]
            buttons: Vec::new(),
        }
    }

    /// Whether a press on a Button whose action is `action` does anything
    /// while its checks hold: it opens a link or sends an event the bead
    /// takes.
    fn does(&self, action: &Value) -> bool {
        match acts(action) {
            Acts::Answers => self.takes == Takes::Answers,
            Acts::Opens => true,
            Acts::Nothing => false,
        }
    }

    /// The component `id` drawn in `width` columns, or nothing once the
    /// drawing has nothing left to spend.
    fn component(&mut self, id: &str, scope: &Scope, width: usize) -> Vec<Row> {
        self.within(id, scope, width, 0)
    }

    /// The component `id` drawn in `width` columns and stretched down to
    /// `tall` rows, or nothing once the drawing has nothing left to spend.
    fn within(&mut self, id: &str, scope: &Scope, width: usize, tall: usize) -> Vec<Row> {
        let Some(component) = self.surface.components.get(id) else {
            return Vec::new();
        };
        if !self.budget.spend(1) {
            return Vec::new();
        }
        let rows = self.drawn(id, component, scope, width, tall);
        if !self.budget.spend(rows.iter().map(Row::cost).sum()) {
            return Vec::new();
        }
        rows
    }

    /// `component`, whose id is `id`, drawn in `width` columns and stretched
    /// down to `tall` rows.
    #[cfg_attr(not(test), allow(unused_variables))]
    fn drawn(
        &mut self,
        id: &str,
        component: &Component,
        scope: &Scope,
        width: usize,
        tall: usize,
    ) -> Vec<Row> {
        match component {
            Component::Column(children, placing) => {
                self.column(children, *placing, scope, width, tall)
            }
            Component::Row(children, placing) => self.row(children, *placing, scope, width, tall),
            Component::List {
                children,
                across: true,
            } => self.row(children, Placing::default(), scope, width, 0),
            Component::List { children, .. } => self
                .children(children, scope, width)
                .into_iter()
                .flatten()
                .collect(),
            Component::Card(child) => {
                if width <= CARD_SIDES {
                    return self.component(child, scope, width);
                }
                let inner = width - CARD_SIDES;
                carded(self.budget, self.component(child, scope, inner), inner)
            }
            Component::Divider { down: false } => vec![Row::of(vec![Span::styled(
                ACROSS.repeat(width),
                palette::QUIET,
            )])],
            // Drawn only beside other children, as tall as they are.
            Component::Divider { down: true } => Vec::new(),
            Component::Text { text, caption } => {
                let said = scope.text(text);
                #[cfg(test)]
                self.shown.push(Shown {
                    component: id.to_string(),
                    item: scope.index(),
                    text: said.clone(),
                });
                if !self.budget.spend_on(&said) {
                    return Vec::new();
                }
                let affords =
                    |rows: usize, bytes: usize| self.budget.affords(rows + bytes / BYTES_A_UNIT);
                let Some(rows) = markdown::rows_within(&said, width, &affords) else {
                    self.budget.exhaust();
                    return Vec::new();
                };
                let rows = rows.into_iter().map(Row::of);
                if *caption {
                    rows.map(|row| row.toned(palette::QUIET)).collect()
                } else {
                    rows.collect()
                }
            }
            Component::Icon(name) => vec![Row::of(vec![Span::raw(
                icon(&text_of(&scope.resolve(name))).to_string(),
            )])],
            Component::Image { url, description } => {
                let url = scope.text(url);
                let mut rows = self.pictured(&url, width);
                rows.extend(media(
                    self.budget,
                    IMAGE,
                    described(scope, description.as_ref()),
                    &url,
                    width,
                ));
                rows
            }
            Component::Video { url, poster } => {
                let mut rows = poster
                    .as_ref()
                    .map(|poster| self.pictured(&scope.text(poster), width))
                    .unwrap_or_default();
                rows.extend(media(self.budget, VIDEO, None, &scope.text(url), width));
                rows
            }
            Component::AudioPlayer { url, description } => media(
                self.budget,
                AUDIO,
                described(scope, description.as_ref()),
                &scope.text(url),
                width,
            ),
            Component::Button {
                child,
                variant,
                action,
                checks,
            } => {
                #[cfg(test)]
                self.buttons.push(self.placed(id));
                let (open, close) = BUTTON;
                let label = if *variant == ButtonVariant::Borderless {
                    self.component(child, scope, width)
                } else {
                    let inner = width.saturating_sub(open.len() + close.len()).max(1);
                    let label = self.component(child, scope, inner);
                    let last = label.len().saturating_sub(1);
                    label
                        .into_iter()
                        .enumerate()
                        .map(|(at, row)| {
                            let lead = if at == 0 {
                                open.to_string()
                            } else {
                                " ".repeat(open.len())
                            };
                            let row = row.behind(vec![Span::raw(lead)]);
                            if at == last {
                                row.before(vec![Span::raw(close)])
                            } else {
                                row
                            }
                        })
                        .collect()
                };
                let label = if *variant == ButtonVariant::Primary {
                    label
                        .into_iter()
                        .map(|row| row.toned(palette::PRIMARY))
                        .collect()
                } else {
                    label
                };
                // Resolved as everything drawn is, so a value a press could
                // not send leaves the surface malformed.
                sends(action, scope);
                let does = self.does(action);
                let failing = self.failing(id, checks, scope, does);
                let first = failing
                    .first()
                    .map(std::slice::from_ref)
                    .unwrap_or_default();
                let why = self.saying(first, width, does);
                if label.iter().all(|row| row.width() == 0) {
                    return label.into_iter().chain(why).collect();
                }
                if !does || !failing.is_empty() {
                    return greyed(label).into_iter().chain(why).collect();
                }
                let button = self.pressable(self.placed(id));
                label
                    .into_iter()
                    .map(|row| row.pressed_as(button))
                    .collect()
            }
            Component::TextField {
                label,
                value,
                placeholder,
                variant,
                checks,
            } => {
                let value = scope.text(value);
                let label = scope.text(label);
                let placeholder = placeholder
                    .as_ref()
                    .map(|placeholder| scope.text(placeholder))
                    .filter(|placeholder| value.is_empty() && !placeholder.is_empty());
                let rows = match placeholder {
                    Some(placeholder) => awaiting(self.budget, &label, &placeholder, width),
                    None if *variant == TextVariant::Obscured => labelled(
                        self.budget,
                        &label,
                        &OBSCURED.repeat(value.chars().count()),
                        width,
                    ),
                    None => labelled(self.budget, &label, &value, width),
                };
                let live = self.live(component, scope);
                let mut rows = self.input(id, live, None, rows);
                rows.extend(self.failing_said(id, live, checks, scope, width));
                rows
            }
            Component::CheckBox {
                label,
                value,
                checks,
            } => {
                let ticked = truth_of(&scope.resolve(value));
                let mark = if ticked { TICKED } else { UNTICKED };
                let rows = marked(self.budget, mark, &scope.text(label), width);
                let live = self.live(component, scope);
                let mut rows = self.input(id, live, None, rows);
                rows.extend(self.failing_said(id, live, checks, scope, width));
                rows
            }
            Component::ChoicePicker {
                label,
                options,
                value,
                several,
                checks,
            } => {
                let chosen = scope.resolve(value);
                // The renderer reads a lone value as the one option chosen.
                let chosen: BTreeSet<&str> = match &chosen {
                    Value::Array(chosen) => chosen.iter().filter_map(Value::as_str).collect(),
                    Value::String(chosen) => BTreeSet::from([chosen.as_str()]),
                    _ => BTreeSet::new(),
                };
                let rows = label
                    .as_ref()
                    .map(|label| wrapped(self.budget, &scope.text(label), width))
                    .unwrap_or_default();
                let indent = if rows.is_empty() { 0 } else { BESIDE };
                let live = self.live(component, scope);
                let mut rows = if live { rows } else { greyed(rows) };
                for (choice, Choice { label, value }) in options.iter().enumerate() {
                    if !self.budget.affords(rows.len()) || !self.budget.spend_on(value) {
                        return Vec::new();
                    }
                    let mark = match (*several, chosen.contains(value.as_str())) {
                        (true, true) => TICKED,
                        (true, false) => UNTICKED,
                        (false, true) => CHOSEN,
                        (false, false) => UNCHOSEN,
                    };
                    let room = width.saturating_sub(indent).max(1);
                    let option = marked(self.budget, mark, &scope.text(label), room);
                    rows.extend(
                        self.input(id, live, Some(choice), option)
                            .into_iter()
                            .map(|row| row.behind(vec![Span::raw(" ".repeat(indent))])),
                    );
                }
                rows.extend(self.failing_said(id, live, checks, scope, width));
                rows
            }
            Component::DateTimeInput {
                label,
                value,
                moment,
                checks,
            } => {
                let label = label
                    .as_ref()
                    .map(|label| scope.text(label))
                    .unwrap_or_default();
                let shown = shown_moment(&scope.text(value), *moment);
                let rows = labelled(self.budget, &label, &shown, width);
                let live = self.live(component, scope);
                let mut rows = self.input(id, live, None, rows);
                rows.extend(self.failing_said(id, live, checks, scope, width));
                rows
            }
            Component::Slider {
                label,
                value,
                range,
                checks,
            } => {
                let label = label
                    .as_ref()
                    .map(|label| scope.text(label))
                    .unwrap_or_default();
                let now = scope.resolve(value);
                let mut rows = labelled(self.budget, &label, &text_of(&now), width);
                rows.push(bar(range.along(&now), width));
                let live = self.live(component, scope);
                let mut rows = self.input(id, live, None, rows);
                rows.extend(self.failing_said(id, live, checks, scope, width));
                rows
            }
            Component::Tabs(tabs) => {
                let shown = self.surface.opened.tab(id, &self.at, tabs.len());
                let mut rows = self.titles(id, tabs, shown, scope, width);
                rows.extend(
                    self.as_child(shown, |d| d.component(&tabs[shown].child, scope, width)),
                );
                rows
            }
            Component::Modal { trigger, content } => {
                let mut rows = self.as_child(0, |d| d.component(trigger, scope, width));
                let unreached: Vec<Vec<usize>> = rows.iter().map(Row::unreached).collect();
                if unreached.iter().any(|spans| !spans.is_empty()) {
                    let modal = self.pressable(self.placed(id));
                    for (row, spans) in rows.iter_mut().zip(unreached) {
                        row.tags
                            .extend(spans.into_iter().map(|span| (span, Tag::Pressable(modal))));
                    }
                }
                if self.surface.opened.open(id, &self.at) {
                    let inner = width.saturating_sub(CARD_SIDES).max(1);
                    let drawn = self.as_child(1, |d| d.component(content, scope, inner));
                    if width > CARD_SIDES {
                        rows.extend(carded(self.budget, drawn, inner));
                    } else {
                        rows.extend(drawn);
                    }
                }
                rows
            }
        }
    }

    /// The titles of the Tabs `id`, side by side on as few rows as hold them
    /// in `width` columns, each over a rule that is heavy under the tab
    /// `shown`. A press reaches each title on any bead, because choosing a
    /// tab writes nothing. A title wider than a row is cut short, and one
    /// that says nothing is drawn as a dash, so that it can still be
    /// pressed.
    fn titles(
        &mut self,
        id: &str,
        tabs: &[Tab],
        shown: usize,
        scope: &Scope,
        width: usize,
    ) -> Vec<Row> {
        let mut lines: Vec<Vec<(usize, String)>> = Vec::new();
        let mut used = 0;
        for (tab, Tab { title, .. }) in tabs.iter().enumerate() {
            let said = one_line(&scope.text(title));
            if !self.budget.spend_on(&said) {
                return Vec::new();
            }
            let said = if said.is_empty() {
                EMPTY.to_string()
            } else {
                cut_to(said, width).unwrap_or_else(|| EMPTY.to_string())
            };
            let wide = columns_of(&said);
            match lines.last_mut() {
                Some(line) if used + BESIDE + wide <= width => {
                    used += BESIDE + wide;
                    line.push((tab, said));
                }
                _ => {
                    used = wide;
                    lines.push(vec![(tab, said)]);
                }
            }
        }
        let mut rows = Vec::new();
        for line in lines {
            let mut titles = Row::default();
            let mut rule = String::new();
            for (n, (tab, said)) in line.into_iter().enumerate() {
                if n > 0 {
                    titles.spans.push(Span::raw(" ".repeat(BESIDE)));
                    rule.push_str(&OTHER_TAB.repeat(BESIDE));
                }
                let under = if tab == shown { SHOWN_TAB } else { OTHER_TAB };
                rule.push_str(&under.repeat(columns_of(&said)));
                let style = if tab == shown {
                    palette::SHOWN_TAB
                } else {
                    Style::default()
                };
                let pressed = self.pressable(Pressable {
                    choice: Some(tab),
                    ..self.placed(id)
                });
                titles
                    .tags
                    .push((titles.spans.len(), Tag::Pressable(pressed)));
                titles.spans.push(Span::styled(said, style));
            }
            rows.push(titles);
            rows.push(Row::of(vec![Span::styled(rule, palette::QUIET)]));
        }
        rows
    }

    /// `rows`, drawn for the input `id`, or for its option `choice` of a
    /// ChoicePicker, as a press reaches them where `live` says one does,
    /// and greyed where not.
    fn input(&mut self, id: &str, live: bool, choice: Option<usize>, rows: Vec<Row>) -> Vec<Row> {
        if !live || rows.iter().all(|row| row.width() == 0) {
            return greyed(rows);
        }
        let pressable = self.pressable(Pressable {
            choice,
            ..self.placed(id)
        });
        rows.into_iter()
            .map(|row| row.pressed_as(pressable))
            .collect()
    }

    /// The message of each of `checks` that fails in `scope`, to draw under
    /// the input `id` they check, as the page draws them, greyed unless a
    /// press reaches the input, as `live` says.
    fn failing_said(
        &mut self,
        id: &str,
        live: bool,
        checks: &[Check],
        scope: &Scope,
        width: usize,
    ) -> Vec<Row> {
        let failing = self.failing(id, checks, scope, false);
        self.saying(&failing, width, live)
    }

    /// The message of each of the component `id`'s `checks` that fails in
    /// `scope`. A Row can size and draw a component more than once, and its
    /// checks are read the first time only, since reading one can cost much
    /// of what the drawing may spend. Each later time shares the messages
    /// read the first, copying none of them. Unless the checks are `needed`,
    /// as a Button's are to say whether a press answers, they only add
    /// messages to the drawing, so checks that cost more than is left say
    /// nothing and the drawing goes on.
    fn failing(&mut self, id: &str, checks: &[Check], scope: &Scope, needed: bool) -> Rc<[String]> {
        let place = (id.to_string(), self.at.clone());
        if let Some(failing) = self.failed.get(&place) {
            return Rc::clone(failing);
        }
        let failing: Rc<[String]> = if needed {
            failing(checks, scope)
        } else {
            self.budget
                .trying(|| failing(checks, scope))
                .unwrap_or_default()
        }
        .into();
        self.failed.insert(place, Rc::clone(&failing));
        failing
    }

    /// `messages` drawn `width` wide under the component they are about,
    /// greyed unless `live`. They only add to the drawing, so messages that
    /// cost more than is left to lay out say nothing and the drawing goes on.
    fn saying(&self, messages: &[String], width: usize, live: bool) -> Vec<Row> {
        self.budget
            .trying(|| said(self.budget, messages, width, live))
            .unwrap_or_default()
    }

    /// Whether a press reaches the input `component` drawn in `scope`: the
    /// bead takes an answer, and the window can edit the input.
    fn live(&self, component: &Component, scope: &Scope) -> bool {
        self.takes == Takes::Answers && editable(component, scope).is_some()
    }

    /// Each of `children` drawn in `width` columns.
    fn children(&mut self, children: &Children, scope: &Scope, width: usize) -> Vec<Vec<Row>> {
        each(children, scope)
            .map(|(child, id, scope)| self.as_child(child, |d| d.component(id, &scope, width)))
            .collect()
    }

    /// `children` one under another in `width` columns, a blank row between
    /// each two as the description holds its paragraphs apart, each placed
    /// across as `placing` aligns it, and spread down `tall` rows as it
    /// justifies them where they reach less far.
    fn column(
        &mut self,
        children: &Children,
        placing: Placing,
        scope: &Scope,
        width: usize,
        tall: usize,
    ) -> Vec<Row> {
        let drawn: Vec<Vec<Row>> = each(children, scope)
            .map(|(child, id, scope)| {
                self.as_child(child, |d| d.across(id, &scope, placing.align, width))
            })
            .filter(|rows| !rows.is_empty())
            .collect();
        let reach = drawn.iter().map(Vec::len).sum::<usize>() + drawn.len().saturating_sub(1);
        let leads = placing
            .justify
            .leads(tall.saturating_sub(reach), drawn.len());
        let mut rows = Vec::new();
        for (at, (child, lead)) in drawn.into_iter().zip(leads).enumerate() {
            let blank = lead + usize::from(at > 0);
            rows.extend((0..blank).map(|_| Row::default()));
            rows.extend(child);
        }
        rows
    }

    /// The component `id` placed across `width` columns as `align` places
    /// it: drawn to fill them where it is stretched, and otherwise at its
    /// own width, at their start, middle or end.
    fn across(&mut self, id: &str, scope: &Scope, align: Align, width: usize) -> Vec<Row> {
        if align == Align::Stretch {
            return self.component(id, scope, width);
        }
        let own = self.unstretched(id, scope, width);
        let rows = self.component(id, scope, own);
        let lead = align.lead(width.saturating_sub(own));
        if lead == 0 {
            return rows;
        }
        if !affords_padding(self.budget, lead * rows.len()) {
            return Vec::new();
        }
        rows.into_iter()
            .map(|row| {
                if row.spans.is_empty() {
                    row
                } else {
                    row.behind(vec![Span::raw(" ".repeat(lead))])
                }
            })
            .collect()
    }

    /// `children` side by side in `width` columns, `BESIDE` columns apart,
    /// sized by `flex::widths`, spaced along the row as `placing` justifies
    /// them and placed down it as it aligns them, the row reaching `tall`
    /// rows at least. Where `width` cannot give each child the least it
    /// takes, or a child draws wider than the columns it is given, they are
    /// drawn one under another instead, and a vertical divider has nothing
    /// to stand between.
    fn row(
        &mut self,
        children: &Children,
        placing: Placing,
        scope: &Scope,
        width: usize,
        tall: usize,
    ) -> Vec<Row> {
        let laid = self.drawing_any(children, scope);
        let gaps = BESIDE * laid.len().saturating_sub(1);
        if gaps >= width {
            return self.under(&laid, width);
        }
        let room = width - gaps;
        let along: Vec<Along> = laid
            .iter()
            .map(|(child, id, scope)| self.as_child(*child, |d| d.along(id, scope, room)))
            .collect();
        let Some(widths) = flex::widths(&along, room) else {
            return self.under(&laid, width);
        };
        // A child that draws differently stretched is drawn after the rest,
        // as tall as they reach, so it is drawn again only where a child
        // drawn after it reaches further.
        let stretched: Vec<bool> = laid
            .iter()
            .map(|(_, id, _)| placing.align == Align::Stretch && self.stretches(id))
            .collect();
        let mut drawn: Vec<Option<Beside>> = laid.iter().map(|_| None).collect();
        let mut stretched_to = vec![0; laid.len()];
        let mut tall = tall;
        for drawing_stretched in [false, true] {
            for (at, ((child, id, scope), wide)) in laid.iter().zip(&widths).enumerate() {
                if stretched[at] != drawing_stretched {
                    continue;
                }
                drawn[at] = Some(if self.a_rule_down(id) {
                    Beside::Divider
                } else {
                    if drawing_stretched {
                        stretched_to[at] = tall;
                    }
                    let tall_to = stretched_to[at];
                    let rows = self.as_child(*child, |d| d.within(id, scope, *wide, tall_to));
                    tall = tall.max(rows.len());
                    Beside::Drawn(rows)
                });
            }
        }
        let mut drawn: Vec<(Beside, usize)> = drawn.into_iter().flatten().zip(widths).collect();
        if drawn
            .iter()
            .any(|(child, wide)| child.rows().is_some_and(|rows| widest(rows) > *wide))
        {
            return self.under(&laid, width);
        }
        for (at, (child, wide)) in drawn.iter_mut().enumerate() {
            if let Beside::Drawn(rows) = child {
                if stretched[at] && stretched_to[at] < tall && rows.len() < tall {
                    let (child, id, scope) = &laid[at];
                    *rows = self.as_child(*child, |d| d.within(id, scope, *wide, tall));
                }
            }
        }
        let draws_any = drawn
            .iter()
            .any(|(child, _)| child.rows().is_some_and(|rows| !rows.is_empty()));
        drawn.retain(|(child, _)| child.rows().map_or(draws_any, |rows| !rows.is_empty()));
        let used = drawn.iter().map(|(_, wide)| wide).sum::<usize>()
            + BESIDE * drawn.len().saturating_sub(1);
        let leads = placing
            .justify
            .leads(width.saturating_sub(used), drawn.len());
        let placed = drawn
            .into_iter()
            .zip(leads)
            .enumerate()
            .map(|(at, ((child, wide), lead))| Placed {
                lead: lead + if at > 0 { BESIDE } else { 0 },
                wide,
                top: child.rows().map_or(0, |rows| {
                    placing.align.lead(tall.saturating_sub(rows.len()))
                }),
                child,
            })
            .collect();
        side_by_side(self.budget, placed)
    }

    /// How laying out a Row of `room` columns weighs its child `id`.
    fn along(&mut self, id: &str, scope: &Scope, room: usize) -> Along {
        if self.a_rule_down(id) {
            let wide = columns_of(DOWN);
            return Along {
                own: wide,
                least: wide,
                weight: None,
            };
        }
        let content = self.own_width(id, scope, room);
        Along {
            own: if self.set_across(id) { room } else { content },
            least: content.clamp(1, LEAST_BESIDE),
            weight: self.surface.weights.get(id).copied(),
        }
    }

    /// `laid` one under another in `width` columns, with no vertical
    /// divider, since nothing stands beside it.
    fn under(&mut self, laid: &[(usize, &str, Scope)], width: usize) -> Vec<Row> {
        let mut rows = Vec::new();
        for (child, id, scope) in laid {
            if !self.a_rule_down(id) {
                rows.extend(self.as_child(*child, |d| d.component(id, scope, width)));
            }
        }
        rows
    }

    /// Each of `children` with the scope it is drawn in, but those that
    /// draw nothing, as `each` gives them.
    fn drawing_any<'c, 's>(
        &self,
        children: &'c Children,
        scope: &'c Scope<'s>,
    ) -> Vec<(usize, &'c str, Scope<'s>)> {
        each(children, scope)
            .filter(|(_, id, scope)| !self.draws_nothing(id, scope))
            .collect()
    }

    /// Whether the component `id` draws nothing at any width: a Column, a
    /// Row or a List none of whose children draws anything.
    fn draws_nothing(&self, id: &str, scope: &Scope) -> bool {
        if !self.budget.spend(1) {
            return false;
        }
        match self.surface.components.get(id) {
            Some(
                Component::Column(children, _)
                | Component::Row(children, _)
                | Component::List { children, .. },
            ) => each(children, scope).all(|(_, id, scope)| self.draws_nothing(id, &scope)),
            _ => false,
        }
    }

    /// Whether the component `id` is a vertical divider.
    fn a_rule_down(&self, id: &str) -> bool {
        matches!(
            self.surface.components.get(id),
            Some(Component::Divider { down: true })
        )
    }

    /// The columns the component `id` takes laid in `width` columns where
    /// nothing stretches it across. The page sets a Column and a rule across
    /// to the whole width, and any other component takes its own.
    fn unstretched(&mut self, id: &str, scope: &Scope, width: usize) -> usize {
        if self.set_across(id) {
            width
        } else {
            self.own_width(id, scope, width)
        }
    }

    /// Whether the page sets the component `id` across the whole width it
    /// is laid in, as it sets a Column and a rule across.
    fn set_across(&self, id: &str) -> bool {
        matches!(
            self.surface.components.get(id),
            Some(Component::Column(..) | Component::Divider { down: false })
        )
    }

    /// The columns the component `id` takes at its own width, never more
    /// than `width`, as the page sizes it inside something sized by what it
    /// holds.
    fn own_width(&mut self, id: &str, scope: &Scope, width: usize) -> usize {
        let Some(component) = self.surface.components.get(id) else {
            return 0;
        };
        if !self.budget.spend(1) {
            return 0;
        }
        let own = match component {
            Component::Column(children, _)
            | Component::List {
                children,
                across: false,
            } => {
                let laid: Vec<(usize, &str, Scope)> = each(children, scope).collect();
                laid.iter()
                    .map(|(child, id, scope)| {
                        self.as_child(*child, |d| d.own_width(id, scope, width))
                    })
                    .max()
                    .unwrap_or(0)
            }
            Component::Divider { down: false } => 0,
            Component::Divider { down: true } => columns_of(DOWN),
            Component::Card(child) if width > CARD_SIDES => {
                self.own_width(child, scope, width - CARD_SIDES).max(1) + CARD_SIDES
            }
            Component::Card(child) => self.own_width(child, scope, width),
            Component::Button {
                child,
                variant,
                action,
                checks,
            } => {
                let label = if *variant == ButtonVariant::Borderless {
                    self.own_width(child, scope, width)
                } else {
                    let (open, close) = BUTTON;
                    let sides = open.len() + close.len();
                    self.own_width(child, scope, width.saturating_sub(sides).max(1)) + sides
                };
                let failing = self.failing(id, checks, scope, self.does(action));
                let first = failing
                    .first()
                    .map(std::slice::from_ref)
                    .unwrap_or_default();
                label.max(widest(&self.saying(first, width, true)))
            }
            Component::Row(children, _) | Component::List { children, .. } => {
                let laid = self.drawing_any(children, scope);
                let gaps = BESIDE * laid.len().saturating_sub(1);
                let room = width.saturating_sub(gaps);
                // A Row gives each child a column at least, as `along` says.
                laid.iter()
                    .map(|(child, id, scope)| {
                        self.as_child(*child, |d| d.own_width(id, scope, room).max(1))
                    })
                    .sum::<usize>()
                    + gaps
            }
            // An open Modal's content is boxed as a Card's child is.
            Component::Modal { trigger, content } => {
                let trigger = self.as_child(0, |d| d.own_width(trigger, scope, width));
                if !self.surface.opened.open(id, &self.at) {
                    trigger
                } else if width > CARD_SIDES {
                    let inner = width - CARD_SIDES;
                    let content = self.as_child(1, |d| d.own_width(content, scope, inner));
                    trigger.max(content.max(1) + CARD_SIDES)
                } else {
                    trigger.max(self.as_child(1, |d| d.own_width(content, scope, width)))
                }
            }
            // Drawn in twice the columns, a component whose own width is more
            // than `width` either fits on a row wider than `width` or wraps
            // to rows of which one is at least `width` wide.
            // Drawn at the place it is laid, so it shows what the reader
            // opened there, with the checks already read there.
            _ => {
                let mut measuring = Drawing {
                    at: self.at.clone(),
                    failed: std::mem::take(&mut self.failed),
                    ..Drawing::new(self.surface, self.budget, self.pictures, self.takes)
                };
                let drawn = measuring.component(id, scope, width.saturating_mul(2));
                self.failed = measuring.failed;
                widest(&drawn)
            }
        };
        own.min(width)
    }

    /// Whether the component `id` draws differently once a Row stretches it
    /// down past where it reaches.
    fn stretches(&self, id: &str) -> bool {
        if !self.budget.spend(1) {
            return false;
        }
        match self.surface.components.get(id) {
            Some(Component::Column(_, placing)) => placing.justify != Justify::Start,
            Some(Component::Row(children, placing)) => match placing.align {
                Align::Center | Align::End => true,
                Align::Stretch => children
                    .ids()
                    .into_iter()
                    .any(|child| self.stretches(child)),
                Align::Start => false,
            },
            _ => false,
        }
    }

    /// What `draw` draws as the child `child` of the component being drawn.
    fn as_child<T>(&mut self, child: usize, draw: impl FnOnce(&mut Self) -> T) -> T {
        self.at.push(child);
        let drawn = draw(self);
        self.at.pop();
        drawn
    }

    /// The Button or input `placed`, by its place in `pressable`. A Row may
    /// draw a child more than once while it lays them out, and every drawing
    /// of the same place is the same Button or input.
    fn pressable(&mut self, placed: Pressable) -> usize {
        match self.pressable.iter().position(|known| *known == placed) {
            Some(button) => button,
            None => {
                self.pressable.push(placed);
                self.pressable.len() - 1
            }
        }
    }

    /// The component `id` as a press names it where it is being drawn.
    fn placed(&self, id: &str) -> Pressable {
        Pressable {
            id: id.to_string(),
            at: self.at.clone(),
            choice: None,
        }
    }
}

/// Each of `children` with the scope it is drawn in, after which child it
/// is as `Pressable::at` counts them: the ones it names, or its template
/// once for each item of the array it reads, until the drawing has nothing
/// left to spend.
fn each<'c, 'a>(
    children: &'c Children,
    scope: &'c Scope<'a>,
) -> Box<dyn Iterator<Item = (usize, &'c str, Scope<'a>)> + 'c> {
    match children {
        Children::Listed(ids) => Box::new(
            ids.iter()
                .enumerate()
                .take_while(|_| !scope.budget.spent())
                .map(|(child, id)| (child, id.as_str(), scope.clone())),
        ),
        Children::Template { component, path } => {
            let count = scope.at(path).and_then(Value::as_array).map_or(0, Vec::len);
            Box::new(
                (0..count)
                    .take_while(|_| !scope.budget.spent())
                    .map(|index| (index, component.as_str(), scope.item(path, index))),
            )
        }
    }
}

/// A child to lie beside others.
enum Beside {
    /// The rows it drew.
    Drawn(Vec<Row>),
    /// A vertical divider, which draws a rule down every row the children
    /// beside it reach.
    Divider,
}

impl Beside {
    /// The rows it drew, where it drew any of its own.
    fn rows(&self) -> Option<&Vec<Row>> {
        match self {
            Beside::Drawn(rows) => Some(rows),
            Beside::Divider => None,
        }
    }
}

/// A child placed in a row of children side by side.
struct Placed {
    child: Beside,
    /// The columns between it and the child before it, or the row's start.
    lead: usize,
    /// The columns it takes.
    wide: usize,
    /// The rows above its first.
    top: usize,
}

impl Placed {
    /// Its cell on row `at`, where a divider draws `rule` on every row.
    fn cell<'a>(&'a self, at: usize, rule: &'a Row) -> Option<&'a Row> {
        match &self.child {
            Beside::Drawn(rows) => at.checked_sub(self.top).and_then(|at| rows.get(at)),
            Beside::Divider => Some(rule),
        }
    }
}

/// `children` side by side as each is placed, down to the last row any of
/// them reaches. A vertical divider draws a rule down every row.
///
/// Each child takes a cell on every row, empty or not, and each cell costs
/// one. They are paid for before they are laid, and the spaces padding each
/// cell to its column's width and leading to it are afforded.
fn side_by_side(budget: &Budget, children: Vec<Placed>) -> Vec<Row> {
    let reach = children
        .iter()
        .filter_map(|placed| placed.child.rows().map(|rows| placed.top + rows.len()))
        .max()
        .unwrap_or(0);
    if reach == 0 {
        return Vec::new();
    }
    if !budget.spend(reach * children.len()) {
        return Vec::new();
    }
    let rule = Row::of(vec![Span::styled(DOWN, palette::QUIET)]);
    let last = children.len() - 1;
    let padding: usize = (0..reach)
        .map(|at| {
            children
                .iter()
                .enumerate()
                .map(|(n, placed)| {
                    let short = if n == last {
                        0
                    } else {
                        let cell = placed.cell(at, &rule).map_or(0, Row::width);
                        placed.wide.saturating_sub(cell)
                    };
                    placed.lead + short
                })
                .sum::<usize>()
        })
        .sum();
    if !affords_padding(budget, padding) {
        return Vec::new();
    }
    // Each child's rows are moved into the rows they are laid beside, so
    // nesting copies none of what a row holds.
    let mut columns: Vec<(Option<std::vec::IntoIter<Row>>, Placed)> = children
        .into_iter()
        .map(|mut placed| {
            let rows = match std::mem::replace(&mut placed.child, Beside::Divider) {
                Beside::Drawn(rows) => Some(rows.into_iter()),
                Beside::Divider => None,
            };
            (rows, placed)
        })
        .collect();
    (0..reach)
        .map(|at| {
            let mut row = Row::default();
            for (n, (rows, placed)) in columns.iter_mut().enumerate() {
                let cell = match rows {
                    Some(rows) if at >= placed.top => rows.next().unwrap_or_default(),
                    Some(_) => Row::default(),
                    None => rule.clone(),
                };
                let cell = if n == last {
                    cell
                } else {
                    cell.padded(placed.wide)
                };
                if placed.lead > 0 {
                    row = row.before(vec![Span::raw(" ".repeat(placed.lead))]);
                }
                let shift = row.spans.len();
                row.tags
                    .extend(cell.tags.into_iter().map(|(span, tag)| (span + shift, tag)));
                row.placed.extend(
                    cell.placed
                        .into_iter()
                        .map(|(span, how)| (span + shift, how)),
                );
                row.spans.extend(cell.spans);
            }
            row
        })
        .collect()
}

/// `rows` in a box `inner` columns wide inside its sides, or nothing where
/// the drawing cannot afford the sides and the spaces padding each row.
fn carded(budget: &Budget, rows: Vec<Row>, inner: usize) -> Vec<Row> {
    let sides = format!("{DOWN}  {DOWN}").len();
    let padding: usize = rows
        .iter()
        .map(|row| inner.saturating_sub(row.width()) + sides)
        .sum();
    if !affords_padding(budget, padding) {
        return Vec::new();
    }
    let rule = |(left, right): (&str, &str)| {
        Row::of(vec![Span::styled(
            format!("{left}{}{right}", ACROSS.repeat(inner + 2)),
            palette::QUIET,
        )])
    };
    let mut boxed = vec![rule(CARD_TOP)];
    boxed.extend(rows.into_iter().map(|row| {
        row.padded(inner)
            .behind(vec![Span::styled(format!("{DOWN} "), palette::QUIET)])
            .before(vec![Span::styled(format!(" {DOWN}"), palette::QUIET)])
    }));
    boxed.push(rule(CARD_FOOT));
    boxed
}

/// Whether the drawing can afford `bytes` of padding laid round rows it has
/// drawn, which it pays for with the finished rows.
fn affords_padding(budget: &Budget, bytes: usize) -> bool {
    budget.affords(bytes / BYTES_A_UNIT)
}

/// A media component's description on one line, where it gives one that
/// says anything.
fn described(scope: &Scope, description: Option<&Value>) -> Option<String> {
    description
        .map(|description| one_line(&scope.text(description)))
        .filter(|description| !description.is_empty())
}

/// The stand-in for an image, a video or an audio clip: its `mark`, its
/// description whole, hanging under itself, then its URL as a link the
/// terminal can open. The link follows the description on its last row
/// where it fits there, and takes a row of its own where it does not, cut
/// short where it is wider than the row. A URL that is no web address has
/// nothing for the terminal to open, and is left off.
fn media(
    budget: &Budget,
    mark: &str,
    description: Option<String>,
    url: &str,
    width: usize,
) -> Vec<Row> {
    let mut rows = match description {
        Some(description) => marked(budget, mark, &description, width),
        None => vec![Row::of(vec![Span::raw(format!("{mark} "))])],
    };
    let Some(last) = rows.len().checked_sub(1) else {
        return rows;
    };
    rows[0].spans[0].style = palette::QUIET;
    let Some(link) = web_address(url) else {
        return rows;
    };
    let hang = columns_of(&format!("{mark} "));
    let room = width.saturating_sub(hang);
    let row = &mut rows[last];
    let alone = row.width() == hang;
    if alone || row.width() + 1 + columns_of(link) <= width {
        if !alone {
            row.spans.push(Span::raw(" "));
        }
        row.linked(link, cut_to(link.to_string(), room));
    } else {
        let mut own = Row::of(vec![Span::raw(" ".repeat(hang))]);
        own.linked(link, cut_to(link.to_string(), room));
        rows.push(own);
    }
    rows
}

/// `text` on one line: each run of white space and control characters in it
/// a single space, and none at either end.
fn one_line(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `text` as it fits in `room` columns: whole, or cut short where there is
/// room for more than the mark that says it was cut.
fn cut_to(text: String, room: usize) -> Option<String> {
    if columns_of(&text) <= room {
        Some(text)
    } else if room > 1 {
        Some(format!("{}{CUT}", head_of(&text, room - 1)))
    } else {
        None
    }
}

/// `url` trimmed, where it is an `http:` or `https:` address with a host.
///
/// A2UI's basic catalog guide checks a media URL so that it cannot run
/// script or read a local file, and this is the part of that check a
/// terminal needs. The guide also lets through a `data:` URL and a relative
/// path, but neither is anything a terminal can open.
pub(crate) fn web_address(url: &str) -> Option<&str> {
    let url = url.trim_matches(|c: char| c.is_whitespace() || c.is_control());
    let scheme = ["https://", "http://"].into_iter().find(|scheme| {
        url.get(..scheme.len())
            .is_some_and(|written| written.eq_ignore_ascii_case(scheme))
    })?;
    let rest = &url[scheme.len()..];
    let authority = &rest[..rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len())];
    let host_and_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, after)| after);
    let (named, port) = match host_and_port.strip_prefix('[') {
        Some(bracketed) => {
            let (inside, after) = bracketed.split_once(']')?;
            let port = if after.is_empty() {
                ""
            } else {
                after.strip_prefix(':')?
            };
            (inside.parse::<Ipv6Addr>().is_ok(), port)
        }
        None => {
            let (host, port) = host_and_port.split_once(':').unwrap_or((host_and_port, ""));
            (a_host_name(host), port)
        }
    };
    (named && a_port(port) && openable(url, url)).then_some(url)
}

/// Whether `port` is one a browser can open, where it is not left out:
/// digits alone, whose number fits in sixteen bits.
fn a_port(port: &str) -> bool {
    port.bytes().all(|b| b.is_ascii_digit()) && (port.is_empty() || port.parse::<u16>().is_ok())
}

/// What a host's name cannot hold, as a browser reads one, besides a
/// control character.
const NOT_IN_A_HOST: &str = " #%/:<>?@[\\]^|";

/// Whether `host` is a host as a browser reads one: once its percent
/// escapes are decoded it is UTF-8 and not empty, it holds nothing a host
/// cannot, and where it ends in a number it is an IPv4 address. A name is
/// not checked against IDNA's rules.
fn a_host_name(host: &str) -> bool {
    let Some(host) = percent_decoded(host) else {
        return false;
    };
    let host = host.as_str();
    let last = host
        .strip_suffix('.')
        .unwrap_or(host)
        .rsplit('.')
        .next()
        .unwrap_or_default();
    let hex = last.strip_prefix("0x").or_else(|| last.strip_prefix("0X"));
    let ends_in_a_number = !last.is_empty()
        && (last.bytes().all(|b| b.is_ascii_digit())
            || hex.is_some_and(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit())));
    !host.is_empty()
        && !host
            .chars()
            .any(|c| c.is_control() || NOT_IN_A_HOST.contains(c))
        && (!ends_in_a_number || an_ipv4_address(host))
}

/// Whether a browser reads `host` as an IPv4 address: one to four numbers
/// between dots, each decimal, hex after `0x` or octal after a leading
/// `0`, every one but the last under 256 and the last filling the bytes
/// the others leave. A single dot after the last number is allowed.
fn an_ipv4_address(host: &str) -> bool {
    let mut parts: Vec<&str> = host.split('.').collect();
    if parts.len() > 1 && parts.last() == Some(&"") {
        parts.pop();
    }
    let numbers: Option<Vec<u64>> = parts.iter().map(|part| ipv4_number(part)).collect();
    let Some(numbers) = numbers.filter(|numbers| numbers.len() <= 4) else {
        return false;
    };
    let (last, rest) = numbers
        .split_last()
        .expect("a host splits into one part at least");
    rest.iter().all(|&number| number < 256) && *last < 256u64.pow(5 - numbers.len() as u32)
}

/// The number one part of an IPv4 address is, as a browser reads it.
fn ipv4_number(part: &str) -> Option<u64> {
    let (digits, radix) = match part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
        Some(hex) => (hex, 16),
        None if part.len() > 1 && part.starts_with('0') => (&part[1..], 8),
        None if part.is_empty() => return None,
        None => (part, 10),
    };
    if digits.is_empty() {
        return Some(0);
    }
    if !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    u64::from_str_radix(digits, radix).ok()
}

/// `written` with each `%` and two hex digits after it read as the byte
/// they name, where the bytes that makes are UTF-8. A `%` without two hex
/// digits after it stays as written.
fn percent_decoded(written: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(written.len());
    let mut rest = written.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        let escaped = (byte == b'%')
            .then(|| after.get(..2))
            .flatten()
            .filter(|hex| hex.iter().all(u8::is_ascii_hexdigit))
            .and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
        match escaped {
            Some(decoded) => {
                bytes.push(decoded);
                rest = &after[2..];
            }
            None => {
                bytes.push(byte);
                rest = after;
            }
        }
    }
    String::from_utf8(bytes).ok()
}

/// An input's label, then its value, wrapped to `width`. The label takes a
/// colon unless it ends in punctuation of its own, and a value nobody has
/// given is drawn as a dash, so an empty input still reads as one.
fn labelled(budget: &Budget, label: &str, value: &str, width: usize) -> Vec<Row> {
    let value = if value.is_empty() { EMPTY } else { value };
    wrapped(budget, &format!("{}{value}", lead_of(label)), width)
}

/// What comes before an input's value: its label, with a colon unless it
/// ends in punctuation of its own, and a space. Nothing for no label.
fn lead_of(label: &str) -> String {
    match label.chars().last() {
        None => String::new(),
        Some(last) if last.is_ascii_punctuation() => format!("{label} "),
        Some(_) => format!("{label}: "),
    }
}

/// An empty field's label, then its placeholder in the grey of a hint, as
/// a browser draws one: on one row where both fit, and otherwise the
/// placeholder wrapped under the label.
fn awaiting(budget: &Budget, label: &str, placeholder: &str, width: usize) -> Vec<Row> {
    let lead = lead_of(label);
    let one_row = vec![
        Span::raw(lead.clone()),
        Span::styled(placeholder.to_string(), palette::QUIET),
    ];
    if !placeholder.contains(['\n', '\r']) && columns(&one_row) <= width {
        return vec![Row::of(one_row)];
    }
    let mut rows = wrapped(budget, lead.trim_end(), width);
    rows.extend(greyed(wrapped(budget, placeholder, width)));
    rows
}

/// A box or a dot, then the text it stands beside, hanging under the text.
fn marked(budget: &Budget, mark: &str, text: &str, width: usize) -> Vec<Row> {
    let lead = format!("{mark} ");
    let hang = columns(&[Span::raw(lead.clone())]);
    wrapped(budget, text, width.saturating_sub(hang).max(1))
        .into_iter()
        .enumerate()
        .map(|(at, row)| {
            let front = if at == 0 {
                lead.clone()
            } else {
                " ".repeat(hang)
            };
            row.behind(vec![Span::raw(front)])
        })
        .collect()
}

/// Plain text wrapped to `width`, each line it was written in on rows of
/// its own, with no markdown read in it, or nothing where the drawing
/// cannot afford the rows it would take. The rows are paid for once they
/// are drawn, and the wrapping stops at the first row the drawing could
/// not pay for.
fn wrapped(budget: &Budget, text: &str, width: usize) -> Vec<Row> {
    wrapped_after(budget, 0, text, width)
}

/// `text` wrapped as `wrapped` wraps it, under `drawn` rows the drawing has
/// yet to pay for.
fn wrapped_after(budget: &Budget, drawn: usize, text: &str, width: usize) -> Vec<Row> {
    let affords = |rows: usize, bytes: usize| budget.affords(drawn + rows + bytes / BYTES_A_UNIT);
    markdown::plain_rows_within(text, width, &affords)
        .unwrap_or_default()
        .into_iter()
        .map(Row::of)
        .collect()
}

/// Each of the failing checks' `messages`, wrapped to `width`: in the
/// colour of a fault where the component they check is `live`, and greyed
/// with it where not. A check that gives no message draws nothing.
fn said(budget: &Budget, messages: &[String], width: usize, live: bool) -> Vec<Row> {
    let tone = if live {
        palette::FAILING_CHECK
    } else {
        palette::QUIET
    };
    let mut rows = Vec::new();
    for message in messages.iter().filter(|message| !message.is_empty()) {
        let said = wrapped_after(budget, rows.len(), message, width);
        rows.extend(said.into_iter().map(|row| row.toned(tone)));
    }
    rows
}

/// A slider's bar, `BAR` columns wide or `width` where that is fewer, with
/// its knob `along` the way from one end to the other. A knob past either
/// end, or nowhere at all, stands at the end it is nearest, or the start.
fn bar(along: f64, width: usize) -> Row {
    let cells = width.clamp(1, BAR);
    let along = if along.is_nan() {
        0.0
    } else {
        along.clamp(0.0, 1.0)
    };
    // Within the bar's cells, since `along` lies between 0 and 1.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let knob = ((along * (cells - 1) as f64).round() as usize).min(cells - 1);
    Row::of(vec![Span::raw(format!(
        "{}{KNOB}{}",
        SLID.repeat(knob),
        UNSLID.repeat(cells - 1 - knob)
    ))])
}

/// `rows` in the grey that says the terminal will not press them.
fn greyed(rows: Vec<Row>) -> Vec<Row> {
    rows.into_iter()
        .map(|row| row.toned(palette::QUIET))
        .collect()
}

/// The glyph the terminal draws for an icon. A name a binding brings that
/// the catalog does not list, or an icon drawn from an SVG path, is drawn as
/// a plain diamond rather than left out.
fn icon(name: &str) -> &'static str {
    glyph(name).unwrap_or("◇")
}

/// The glyph the terminal draws for each name the basic catalog lists for
/// an icon, and nothing for any other name.
pub(super) fn glyph(name: &str) -> Option<&'static str> {
    Some(match name {
        "accountCircle" | "person" => "👤",
        "add" => "+",
        "arrowBack" => "←",
        "arrowForward" => "→",
        "attachFile" => "📎",
        "calendarToday" | "event" => "📅",
        "call" | "phone" => "☎",
        "camera" | "photo" => "📷",
        "check" => "✓",
        "close" => "✕",
        "delete" => "🗑",
        "download" => "⤓",
        "edit" => "✎",
        "error" => "⊘",
        "fastForward" => "⏩",
        "favorite" => "♥",
        "favoriteOff" => "♡",
        "folder" => "📁",
        "help" => "?",
        "home" => "⌂",
        "info" => "ⓘ",
        "locationOn" => "📍",
        "lock" => "🔒",
        "lockOpen" => "🔓",
        "mail" => "✉",
        "menu" => "☰",
        "moreVert" => "⋮",
        "moreHoriz" => "⋯",
        "notificationsOff" => "🔕",
        "notifications" => "🔔",
        "pause" => "⏸",
        "payment" => "💳",
        "play" => "▶",
        "print" => "🖶",
        "refresh" => "↻",
        "rewind" => "⏪",
        "search" => "🔍",
        "send" => "➤",
        "settings" => "⚙",
        "share" => "⇪",
        "shoppingCart" => "🛒",
        "skipNext" => "⏭",
        "skipPrevious" => "⏮",
        "star" => "★",
        "starHalf" => "⯪",
        "starOff" => "☆",
        "stop" => "⏹",
        "upload" => "⤒",
        "visibility" => "👁",
        "visibilityOff" => "⊝",
        "volumeDown" => "🔉",
        "volumeMute" | "volumeOff" => "🔇",
        "volumeUp" => "🔊",
        "warning" => "⚠",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::view::a2ui::MOST_WORK;

    /// A text of many short lines takes a row for each line however few
    /// columns it holds, so it is not wrapped where the budget cannot pay
    /// for them.
    #[test]
    fn a_text_of_more_lines_than_the_budget_is_not_wrapped() {
        assert_eq!(wrapped(&Budget::new(), &"\n".repeat(10), 80).len(), 11);
        assert!(wrapped(&Budget::new(), &"\n".repeat(2_000_000), 80).is_empty());
    }

    /// A run of spaces wraps to one space between words, so the rows a text
    /// takes are counted from its words rather than from every space.
    #[test]
    fn a_text_is_counted_from_its_words_not_its_spaces() {
        let spaced = format!("ebb{}flood", " ".repeat(2_000_000));
        assert_eq!(wrapped(&Budget::new(), &spaced, 9).len(), 1);
        assert_eq!(wrapped(&Budget::new(), &spaced, 1).len(), 8);
    }

    /// Words a little over half a row wide take a row each, so a text is
    /// held to the rows it wraps to rather than to its width over the
    /// window's.
    #[test]
    fn a_text_is_held_to_the_rows_it_wraps_to() {
        let words = vec!["a".repeat(40); 100].join(" ");
        let budget = Budget::new();
        assert!(budget.spend(MOST_WORK - 200));
        assert!(wrapped(&budget, &words, 79).is_empty());
        let budget = Budget::new();
        assert!(budget.spend(MOST_WORK - 400));
        assert_eq!(wrapped(&budget, &words, 79).len(), 100);
    }

    /// Work tried spends an allowance of its own, and gives nothing where it
    /// runs out of it, leaving the drawing all it had. Work that finds the
    /// surface cannot be drawn still stops the drawing.
    #[test]
    fn work_tried_spends_an_allowance_of_its_own() {
        let budget = Budget::new();
        assert_eq!(budget.trying(|| budget.spend(100)), Some(true));
        let tried = budget.trying(|| budget.spend(300) && budget.spend(MOST_WORK));
        assert_eq!(tried, None);
        assert!(!budget.spent());
        assert_eq!(budget.trying(|| budget.spend(MOST_WORK - 400)), Some(true));
        assert_eq!(budget.trying(|| budget.spend(1)), None);
        assert!(budget.spend(MOST_WORK));
        assert!(!budget.spend(1));
        assert_eq!(budget.trying(|| ()), None);

        let budget = Budget::new();
        let refused = budget.trying(|| budget.refuse(Refusal::Malformed));
        assert_eq!(refused, None);
        assert_eq!(budget.refusal(), Some(Refusal::Malformed));
    }

    /// Rows of one letter, `count` of them.
    fn letters(count: usize) -> Vec<Row> {
        vec![Row::of(vec![Span::raw("N")]); count]
    }

    /// A budget with only `work` left.
    fn leaving(work: usize) -> Budget {
        let budget = Budget::new();
        budget.spend(budget.left.get() - work);
        budget
    }

    /// A Card pads each row it holds across its width, and lays none of it
    /// where the drawing cannot pay for the padding.
    #[test]
    fn a_card_lays_no_padding_the_budget_cannot_pay_for() {
        assert_eq!(carded(&leaving(1_000), letters(10), 100).len(), 12);
        let budget = leaving(1_000);
        assert!(carded(&budget, letters(1_000), 100).is_empty());
        assert!(budget.spent());
    }

    /// `child` placed `wide` columns across, `BESIDE` columns after the one
    /// before it.
    fn placed(child: Beside, wide: usize) -> Placed {
        Placed {
            child,
            lead: BESIDE,
            wide,
            top: 0,
        }
    }

    /// Children side by side pad each cell to its column's width, and lay
    /// none of it where the drawing cannot pay for the padding.
    #[test]
    fn children_side_by_side_lay_no_padding_the_budget_cannot_pay_for() {
        let wide = vec![Row::of(vec![Span::raw("N".repeat(100))])];
        let beside = |budget: &Budget| {
            let children = vec![
                placed(Beside::Drawn(wide.clone()), 100),
                placed(Beside::Drawn(letters(1_000)), 1),
            ];
            side_by_side(budget, children)
        };
        assert_eq!(beside(&leaving(100_000)).len(), 1_000);
        let budget = leaving(3_000);
        assert!(beside(&budget).is_empty());
        assert!(budget.spent());
    }

    /// Children side by side that draw nothing, such as a row's template
    /// over an empty array, or dividers with nothing to stand between, lay
    /// no rows.
    #[test]
    fn children_side_by_side_that_draw_nothing_lay_no_rows() {
        let budget = Budget::new();
        assert!(side_by_side(&budget, Vec::new()).is_empty());
        let only_dividers = vec![placed(Beside::Divider, 1), placed(Beside::Divider, 1)];
        assert!(side_by_side(&budget, only_dividers).is_empty());
        let empty = vec![
            placed(Beside::Drawn(Vec::new()), 0),
            placed(Beside::Divider, 1),
        ];
        assert!(side_by_side(&budget, empty).is_empty());
    }

    /// Dividers beside a tall child are paid for before any is drawn, so a
    /// drawing that cannot pay for them draws none.
    #[test]
    fn dividers_beside_a_tall_child_are_paid_for_before_any_is_drawn() {
        let mut children = vec![placed(Beside::Drawn(letters(100_000)), 1)];
        children.extend((0..10_000).map(|_| placed(Beside::Divider, 1)));
        let budget = leaving(1_000);
        assert!(side_by_side(&budget, children).is_empty());
        assert!(budget.spent());
    }

    /// Once the drawing has nothing left to spend, a list template stops
    /// drawing items instead of going on to the end of its array.
    #[test]
    fn a_list_template_draws_no_item_once_the_budget_is_spent() {
        let stored = json!({"version": "1.0", "createSurface": {
            "surfaceId": "ark-7d3",
            "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components": [
                {"id": "root", "component": "List", "children": {"componentId": "berth", "path": "/berths"}},
                {"id": "berth", "component": "Divider"},
            ],
            "dataModel": {"berths": [1, 2, 3]},
        }})
        .to_string();
        let surface = super::super::read(&stored, "ark-7d3").expect("it reads");
        let Some(Component::List { children, .. }) = surface.components.get(ROOT) else {
            panic!("the root is a List");
        };
        let budget = Budget::new();
        let scope = Scope::root(&surface.model, &budget);
        assert_eq!(
            Drawing::new(&surface, &budget, Pictures::NONE, Takes::NoAnswer)
                .children(children, &scope, 60)
                .len(),
            3
        );
        budget.refuse(Refusal::TooLarge);
        assert!(
            Drawing::new(&surface, &budget, Pictures::NONE, Takes::NoAnswer)
                .children(children, &scope, 60)
                .is_empty()
        );
    }

    /// Once the drawing has nothing left to spend, a component stops at the
    /// children it names instead of looking each of the rest up.
    #[test]
    fn a_list_of_named_children_draws_none_once_the_budget_is_spent() {
        let stored = json!({"version": "1.0", "createSurface": {
            "surfaceId": "ark-7d3",
            "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components": [
                {"id": "root", "component": "Column", "children": ["berth", "berth", "berth"]},
                {"id": "berth", "component": "Divider"},
            ],
        }})
        .to_string();
        let surface = super::super::read(&stored, "ark-7d3").expect("it reads");
        let Some(Component::Column(children, _)) = surface.components.get(ROOT) else {
            panic!("the root is a Column");
        };
        let budget = Budget::new();
        let scope = Scope::root(&surface.model, &budget);
        budget.refuse(Refusal::TooLarge);
        assert!(
            Drawing::new(&surface, &budget, Pictures::NONE, Takes::NoAnswer)
                .children(children, &scope, 60)
                .is_empty()
        );
    }

    /// An input reads its value once to draw it and once more to learn
    /// whether a press reaches it, and no more to say its failing checks'
    /// messages, whether it has any or not.
    #[test]
    fn an_input_reads_whether_a_press_reaches_it_once() {
        let log = "a".repeat(160_000);
        let short = json!([{"condition": {"@call": "length", "args": {"value": {"@path": "/log"}, "max": 3}},
                            "message": "Keep the log short"}]);
        for checks in [json!([]), short] {
            let stored = json!({"version": "1.0", "createSurface": {
                "surfaceId": "ark-7d3",
                "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
                "components": [
                    {"id": "root", "component": "TextField", "label": "Log", "value": {"@path": "/log"},
                     "@checks": checks},
                ],
                "dataModel": {"log": log},
            }})
            .to_string();
            let surface = super::super::read(&stored, "ark-7d3").expect("it reads");
            let spent = |takes| {
                let budget = Budget::new();
                let scope = Scope::root(&surface.model, &budget);
                let left = budget.left.get();
                Drawing::new(&surface, &budget, Pictures::NONE, takes).component(ROOT, &scope, 60);
                left - budget.left.get()
            };
            let reading_the_value = log.len() / BYTES_A_UNIT;
            let read_to_answer = spent(Takes::Answers) - spent(Takes::NoAnswer);
            assert!(
                read_to_answer < 2 * reading_the_value,
                "with checks {checks}, {read_to_answer} spent to learn a press reaches it"
            );
        }
    }

    /// A component's failing checks, asked for again at the same place,
    /// are the messages read the first time, not a copy of them.
    #[test]
    fn checks_asked_for_again_share_their_messages() {
        let stored = json!({"version": "1.0", "createSurface": {
            "surfaceId": "ark-7d3",
            "catalogId": "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json",
            "components": [{"id": "root", "component": "Divider"}],
        }})
        .to_string();
        let surface = super::super::read(&stored, "ark-7d3").expect("it reads");
        let checks = vec![Check {
            condition: json!({"@path": "/unset"}),
            message: Some("Name the vessel".to_string()),
        }];
        let budget = Budget::new();
        let scope = Scope::root(&surface.model, &budget);
        let mut drawing = Drawing::new(&surface, &budget, Pictures::NONE, Takes::NoAnswer);
        let first = drawing.failing("moor", &checks, &scope, true);
        let again = drawing.failing("moor", &checks, &scope, true);
        assert_eq!(*first, ["Name the vessel".to_string()]);
        assert!(Rc::ptr_eq(&first, &again));
    }

    /// Once the drawing has nothing left to spend, a component's checks say
    /// nothing instead of reading each check that is left as failing.
    #[test]
    fn checks_say_nothing_once_the_budget_is_spent() {
        let checks = vec![
            Check {
                condition: json!({"@path": "/unset"}),
                message: Some("Name the vessel".to_string()),
            };
            3
        ];
        let model = json!({});
        let budget = Budget::new();
        let scope = Scope::root(&model, &budget);
        assert_eq!(failing(&checks, &scope).len(), 3);
        budget.refuse(Refusal::TooLarge);
        assert!(failing(&checks, &scope).is_empty());
    }
}
