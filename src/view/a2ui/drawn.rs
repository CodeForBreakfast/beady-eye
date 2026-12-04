//! A surface drawn as rows of the bead window: each component as rows of its
//! own, laid out by the layout components around it. Every input is greyed,
//! because the terminal edits none, and so is every Button no press reaches.

use std::collections::BTreeSet;
use std::net::Ipv6Addr;

use ratatui::style::Style;
use ratatui::text::Span;
use serde_json::Value;

use super::bound::{text_of, truth_of, Scope};
use super::press::{acts, failing, sends, Acts};
use super::{
    Budget, ButtonVariant, Children, Choice, Component, Pressable, Refusal, Surface, Takes,
    BYTES_A_UNIT,
};
use crate::view::fitted::{columns, head_of, openable, CUT};
use crate::view::markdown::{self, columns_of};
use crate::view::palette;

/// The id A2UI gives the component a surface starts from.
pub(super) const ROOT: &str = "root";

/// The columns between two children drawn side by side.
const BESIDE: usize = 2;

/// What stands in for an image, which the terminal does not decode.
const IMAGE: &str = "▣";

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

/// The brackets a bordered `Button` is drawn between.
const BUTTON: (&str, &str) = ("[ ", " ]");

/// The rows a surface draws, with the URL each linked span goes to and the
/// spans each Button a press reaches is drawn as.
#[derive(Debug, Default)]
pub(crate) struct Drawn {
    pub(crate) rows: Vec<Vec<Span<'static>>>,
    /// Which span of which row is a link, and where it goes.
    pub(crate) links: Vec<(usize, usize, String)>,
    /// Each Button a press reaches, in the order the surface draws them.
    pub(crate) buttons: Vec<DrawnButton>,
}

/// A Button a press reaches, and which span of which row it is drawn as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DrawnButton {
    pub(crate) pressable: Pressable,
    pub(crate) spans: Vec<(usize, usize)>,
}

/// What a span of a row being laid out is part of.
#[derive(Debug, Clone)]
enum Tag {
    /// A link, to where it goes.
    Link(String),
    /// The Button a press reaches, by its place in `Drawing::pressable`.
    Button(usize),
}

/// One row while it is being laid out: its spans, and which of them are part
/// of a link or a Button.
#[derive(Debug, Clone, Default)]
struct Row {
    spans: Vec<Span<'static>>,
    tags: Vec<(usize, Tag)>,
}

impl Row {
    fn of(spans: Vec<Span<'static>>) -> Self {
        Row {
            spans,
            tags: Vec::new(),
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

    /// The row with every span tagged as part of the Button `button`.
    fn pressed_as(mut self, button: usize) -> Self {
        self.tags
            .extend((0..self.spans.len()).map(|span| (span, Tag::Button(button))));
        self
    }

    /// The row with `spans` in front of it.
    fn behind(mut self, spans: Vec<Span<'static>>) -> Self {
        let shift = spans.len();
        for (at, _) in &mut self.tags {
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

    /// The row with `tone` laid over every span.
    fn toned(mut self, tone: Style) -> Self {
        for span in &mut self.spans {
            span.style = span.style.patch(tone);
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
    /// The surface drawn in `width` columns, for a bead that `takes` an
    /// answer from a press or not.
    pub(crate) fn drawn(&self, width: usize, takes: Takes) -> Result<Drawn, Refusal> {
        let budget = Budget::new();
        let mut drawing = Drawing::new(self, &budget, takes);
        let rows = drawing.component(ROOT, &Scope::root(&self.model, &budget), width.max(1));
        if let Some(refusal) = budget.refusal() {
            return Err(refusal);
        }
        let mut drawn = Drawn {
            buttons: drawing
                .pressable
                .into_iter()
                .map(|pressable| DrawnButton {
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
                    Tag::Button(button) => drawn.buttons[button].spans.push((at, span)),
                }
            }
            drawn.rows.push(row.spans);
        }
        Ok(drawn)
    }

    /// What each Text the surface draws shows, in the order it is drawn.
    #[cfg(test)]
    pub(super) fn shown(&self) -> Vec<Shown> {
        let budget = Budget::new();
        let mut drawing = Drawing::new(self, &budget, Takes::NoAnswer);
        drawing.component(ROOT, &Scope::root(&self.model, &budget), 80);
        drawing.shown
    }

    /// Each Button the surface draws, whether a press reaches it or not, in
    /// the order it is drawn.
    #[cfg(test)]
    pub(super) fn buttons(&self) -> Vec<Pressable> {
        let budget = Budget::new();
        let mut drawing = Drawing::new(self, &budget, Takes::NoAnswer);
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
    /// Each Button a press reaches, in the order it is drawn.
    pressable: Vec<Pressable>,
    /// The place of the component being drawn, as `Pressable::at` gives it.
    at: Vec<usize>,
    #[cfg(test)]
    shown: Vec<Shown>,
    #[cfg(test)]
    buttons: Vec<Pressable>,
}

impl<'a> Drawing<'a> {
    fn new(surface: &'a Surface, budget: &'a Budget, takes: Takes) -> Self {
        Drawing {
            surface,
            budget,
            takes,
            pressable: Vec::new(),
            at: Vec::new(),
            #[cfg(test)]
            shown: Vec::new(),
            #[cfg(test)]
            buttons: Vec::new(),
        }
    }

    /// Whether a press reaches the Button `id` drawn in `scope`: its checks
    /// hold, and it opens a link or sends an event the bead takes.
    fn reaches(&self, scope: &Scope, action: &Value, checks: &[super::Check]) -> bool {
        let does = match acts(action) {
            Acts::Answers => self.takes == Takes::Answers,
            Acts::Opens => true,
            Acts::Nothing => false,
        };
        does && failing(checks, scope).is_empty()
    }

    /// The component `id` drawn in `width` columns, or nothing once the
    /// drawing has nothing left to spend.
    fn component(&mut self, id: &str, scope: &Scope, width: usize) -> Vec<Row> {
        let Some(component) = self.surface.components.get(id) else {
            return Vec::new();
        };
        if !self.budget.spend(1) {
            return Vec::new();
        }
        let rows = self.drawn(id, component, scope, width);
        if !self.budget.spend(rows.iter().map(Row::cost).sum()) {
            return Vec::new();
        }
        rows
    }

    /// `component`, whose id is `id`, drawn in `width` columns.
    #[cfg_attr(not(test), allow(unused_variables))]
    fn drawn(&mut self, id: &str, component: &Component, scope: &Scope, width: usize) -> Vec<Row> {
        match component {
            Component::Column(children) => {
                let drawn = self.children(children, scope, width);
                spaced(drawn)
            }
            Component::Row(children) => {
                let beside = self.beside(children, scope, width);
                beside_or_under(self.budget, beside, width)
            }
            Component::List {
                children,
                across: true,
            } => {
                let beside = self.beside(children, scope, width);
                beside_or_under(self.budget, beside, width)
            }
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
                let description = description
                    .as_ref()
                    .map(|description| one_line(&scope.text(description)))
                    .filter(|description| !description.is_empty());
                vec![image(description, &url, width)]
            }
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
                if label.iter().all(|row| row.width() == 0) {
                    return label;
                }
                if !self.reaches(scope, action, checks) {
                    return greyed(label);
                }
                let button = self.pressable.len();
                self.pressable.push(self.placed(id));
                label
                    .into_iter()
                    .map(|row| row.pressed_as(button))
                    .collect()
            }
            // A placeholder is not drawn: in a window that is never typed
            // into, it would read as a value somebody gave.
            Component::TextField {
                label,
                value,
                obscured,
            } => {
                let value = scope.text(value);
                let shown = if *obscured {
                    OBSCURED.repeat(value.chars().count())
                } else {
                    value
                };
                greyed(labelled(self.budget, &scope.text(label), &shown, width))
            }
            Component::CheckBox { label, value } => {
                let ticked = truth_of(&scope.resolve(value));
                let mark = if ticked { TICKED } else { UNTICKED };
                greyed(marked(self.budget, mark, &scope.text(label), width))
            }
            Component::ChoicePicker {
                label,
                options,
                value,
                several,
            } => {
                let chosen = scope.resolve(value);
                let chosen: BTreeSet<&str> = chosen
                    .as_array()
                    .map(|chosen| chosen.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let mut rows = label
                    .as_ref()
                    .map(|label| wrapped(self.budget, &scope.text(label), width))
                    .unwrap_or_default();
                let indent = if rows.is_empty() { 0 } else { BESIDE };
                for Choice { label, value } in options {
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
                    rows.extend(
                        marked(self.budget, mark, &scope.text(label), room)
                            .into_iter()
                            .map(|row| row.behind(vec![Span::raw(" ".repeat(indent))])),
                    );
                }
                greyed(rows)
            }
            Component::DateTimeInput { label, value } => {
                let label = label
                    .as_ref()
                    .map(|label| scope.text(label))
                    .unwrap_or_default();
                greyed(labelled(self.budget, &label, &scope.text(value), width))
            }
        }
    }

    /// Each of `children` drawn in `width` columns: the ones it names, or
    /// its template once for each item of the array it reads.
    /// `children` drawn to lie side by side, each in `width` columns.
    fn beside(&mut self, children: &Children, scope: &Scope, width: usize) -> Vec<Beside> {
        let drawn = self.children(children, scope, width);
        drawn
            .into_iter()
            .enumerate()
            .map(|(n, rows)| {
                let id = match children {
                    Children::Listed(ids) => ids[n].as_str(),
                    Children::Template { component, .. } => component.as_str(),
                };
                match self.surface.components.get(id) {
                    Some(Component::Divider { down: true }) => Beside::Divider,
                    _ => Beside::Drawn(rows),
                }
            })
            .collect()
    }

    fn children(&mut self, children: &Children, scope: &Scope, width: usize) -> Vec<Vec<Row>> {
        match children {
            Children::Listed(ids) => ids
                .iter()
                .enumerate()
                .take_while(|_| !self.budget.spent())
                .map(|(child, id)| self.child(child, id, scope, width))
                .collect(),
            Children::Template { component, path } => {
                let count = scope.at(path).and_then(Value::as_array).map_or(0, Vec::len);
                (0..count)
                    .take_while(|_| !self.budget.spent())
                    .map(|index| self.child(index, component, &scope.item(path, index), width))
                    .collect()
            }
        }
    }

    /// The component `id`, drawn as the child `child` of the one being
    /// drawn.
    fn child(&mut self, child: usize, id: &str, scope: &Scope, width: usize) -> Vec<Row> {
        self.at.push(child);
        let rows = self.component(id, scope, width);
        self.at.pop();
        rows
    }

    /// The Button `id` as a press names it where it is being drawn.
    fn placed(&self, id: &str) -> Pressable {
        Pressable {
            id: id.to_string(),
            at: self.at.clone(),
        }
    }
}

/// Children one under another, with a blank row between each two, as the
/// description holds its paragraphs apart.
fn spaced(children: Vec<Vec<Row>>) -> Vec<Row> {
    let mut rows = Vec::new();
    for child in children.into_iter().filter(|child| !child.is_empty()) {
        if !rows.is_empty() {
            rows.push(Row::default());
        }
        rows.extend(child);
    }
    rows
}

/// A child to lie beside others.
enum Beside {
    /// The rows it drew.
    Drawn(Vec<Row>),
    /// A vertical divider, which draws a rule down as tall as the tallest
    /// child beside it.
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

    /// Its cell on row `at`, where a divider draws `rule` on every row.
    fn cell<'a>(&'a self, at: usize, rule: &'a Row) -> Option<&'a Row> {
        match self {
            Beside::Drawn(rows) => rows.get(at),
            Beside::Divider => Some(rule),
        }
    }
}

/// Children side by side, `BESIDE` columns apart, where they fit across
/// `width` as they are drawn, and one under another where they do not. A
/// vertical divider stands between children side by side, and has nothing
/// to stand between one under another.
///
/// Side by side, each child takes a cell on every row of the tallest, empty
/// or not, and each cell costs one. They are paid for before they are laid,
/// and the spaces padding each cell to its column's width are afforded.
fn beside_or_under(budget: &Budget, children: Vec<Beside>, width: usize) -> Vec<Row> {
    let tallest = children
        .iter()
        .filter_map(Beside::rows)
        .map(Vec::len)
        .max()
        .unwrap_or(0);
    let rule = Row::of(vec![Span::styled(DOWN, palette::QUIET)]);
    let children: Vec<Beside> = children
        .into_iter()
        .filter(|child| child.rows().map_or(tallest > 0, |rows| !rows.is_empty()))
        .collect();
    let widths: Vec<usize> = children
        .iter()
        .map(|child| child.rows().map_or(rule.width(), |rows| widest(rows)))
        .collect();
    let across = widths.iter().sum::<usize>() + BESIDE * children.len().saturating_sub(1);
    if across > width {
        return children
            .into_iter()
            .filter_map(|child| match child {
                Beside::Drawn(rows) => Some(rows),
                Beside::Divider => None,
            })
            .flatten()
            .collect();
    }
    if !budget.spend(tallest * children.len()) {
        return Vec::new();
    }
    let padding: usize = (0..tallest)
        .map(|at| {
            let last = children.len() - 1;
            let short: usize = children[..last]
                .iter()
                .zip(&widths)
                .map(|(child, wide)| wide - child.cell(at, &rule).map_or(0, Row::width))
                .sum();
            short + BESIDE * last
        })
        .sum();
    if !affords_padding(budget, padding) {
        return Vec::new();
    }
    // Each child's rows are moved into the rows they are laid beside, so
    // nesting copies none of what a row holds.
    let mut columns: Vec<Option<std::vec::IntoIter<Row>>> = children
        .into_iter()
        .map(|child| match child {
            Beside::Drawn(rows) => Some(rows.into_iter()),
            Beside::Divider => None,
        })
        .collect();
    (0..tallest)
        .map(|_| {
            let mut row = Row::default();
            let last = columns.len() - 1;
            for (n, (column, wide)) in columns.iter_mut().zip(&widths).enumerate() {
                let cell = match column {
                    Some(rows) => rows.next().unwrap_or_default(),
                    None => rule.clone(),
                };
                let cell = if n == last { cell } else { cell.padded(*wide) };
                if n > 0 {
                    row = row.before(vec![Span::raw(" ".repeat(BESIDE))]);
                }
                let shift = row.spans.len();
                row.tags
                    .extend(cell.tags.into_iter().map(|(span, tag)| (span + shift, tag)));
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

/// The stand-in line for an image: its description, then its URL as a link
/// the terminal can open. A description too long for `width` is cut short
/// so that the link stays on the row. Where the URL is too wide to leave the
/// description room, the description alone is the link, and an image with
/// no description shows its URL cut short. A URL that is no web address has
/// nothing for the terminal to open, and is left off the line.
fn image(description: Option<String>, url: &str, width: usize) -> Row {
    let mut row = Row::of(vec![Span::styled(format!("{IMAGE} "), palette::QUIET)]);
    let room = width.saturating_sub(columns(&row.spans));
    let link = web_address(url);
    let beside = |link: &str| columns_of(link) + 1;
    match (description, link) {
        (Some(description), Some(link)) if beside(link) + 1 >= room => {
            row.linked(link, cut_to(description, room));
        }
        (description, Some(link)) => {
            if let Some(said) =
                description.and_then(|description| cut_to(description, room - beside(link)))
            {
                row.spans.push(Span::raw(format!("{said} ")));
            }
            row.linked(link, cut_to(link.to_string(), room));
        }
        (Some(description), None) => {
            if let Some(said) = cut_to(description, room) {
                row.spans.push(Span::raw(said));
            }
        }
        (None, None) => {}
    }
    row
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
    let said = match label.chars().last() {
        None => value.to_string(),
        Some(last) if last.is_ascii_punctuation() => format!("{label} {value}"),
        Some(_) => format!("{label}: {value}"),
    };
    wrapped(budget, &said, width)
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
    let affords = |rows: usize, bytes: usize| budget.affords(rows + bytes / BYTES_A_UNIT);
    markdown::plain_rows_within(text, width, &affords)
        .unwrap_or_default()
        .into_iter()
        .map(Row::of)
        .collect()
}

/// `rows` in the grey that says the terminal will not press them.
fn greyed(rows: Vec<Row>) -> Vec<Row> {
    rows.into_iter()
        .map(|row| row.toned(palette::QUIET))
        .collect()
}

/// The glyph the terminal draws for one of the basic catalog's icons. A name
/// the catalog does not list, or an icon drawn from an SVG path, is drawn as
/// a plain diamond rather than left out.
fn icon(name: &str) -> &'static str {
    match name {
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
        _ => "◇",
    }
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

    /// Children side by side pad each cell to its column's width, and lay
    /// none of it where the drawing cannot pay for the padding.
    #[test]
    fn children_side_by_side_lay_no_padding_the_budget_cannot_pay_for() {
        let wide = vec![Row::of(vec![Span::raw("N".repeat(100))])];
        let beside = |budget: &Budget| {
            let children = vec![Beside::Drawn(wide.clone()), Beside::Drawn(letters(1_000))];
            beside_or_under(budget, children, 200)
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
        assert!(beside_or_under(&budget, Vec::new(), 80).is_empty());
        let only_dividers = vec![Beside::Divider, Beside::Divider];
        assert!(beside_or_under(&budget, only_dividers, 80).is_empty());
        let empty = vec![Beside::Drawn(Vec::new()), Beside::Divider];
        assert!(beside_or_under(&budget, empty, 80).is_empty());
    }

    /// Dividers beside a tall child are paid for before any is drawn, so a
    /// drawing that cannot pay for them draws none.
    #[test]
    fn dividers_beside_a_tall_child_are_paid_for_before_any_is_drawn() {
        let mut children = vec![Beside::Drawn(letters(100_000))];
        children.extend((0..10_000).map(|_| Beside::Divider));
        let budget = leaving(1_000);
        assert!(beside_or_under(&budget, children, 1_000_000).is_empty());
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
            Drawing::new(&surface, &budget, Takes::NoAnswer)
                .children(children, &scope, 60)
                .len(),
            3
        );
        budget.refuse(Refusal::TooLarge);
        assert!(Drawing::new(&surface, &budget, Takes::NoAnswer)
            .children(children, &scope, 60)
            .is_empty());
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
        let Some(Component::Column(children)) = surface.components.get(ROOT) else {
            panic!("the root is a Column");
        };
        let budget = Budget::new();
        let scope = Scope::root(&surface.model, &budget);
        budget.refuse(Refusal::TooLarge);
        assert!(Drawing::new(&surface, &budget, Takes::NoAnswer)
            .children(children, &scope, 60)
            .is_empty());
    }
}
