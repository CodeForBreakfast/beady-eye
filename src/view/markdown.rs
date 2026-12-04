//! The description and the notes, rendered as markdown into the rows the
//! window scrolls.

use std::cell::Cell;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use ratatui::style::Style;
use ratatui::text::Span;

use crate::view::palette;

/// `text` laid out in `width` columns: one row per screen row, styled where
/// the markdown says so.
pub(crate) fn rows(text: &str, width: usize) -> Vec<Vec<Span<'static>>> {
    rows_within(text, width, &|_, _| true).unwrap_or_default()
}

/// `text` laid out as `rows` lays it out, or nothing once `affords` says
/// the layout may not take the rows it is writing and the bytes of text
/// they hold, their indents and bars included. A text can say far more than
/// it holds, such as a link's destination written out after every link to
/// it, so the layout stops as soon as it would take more than it may rather
/// than once it is done.
pub(crate) fn rows_within(
    text: &str,
    width: usize,
    affords: &dyn Fn(usize, usize) -> bool,
) -> Option<Vec<Vec<Span<'static>>>> {
    let allowance = Allowance::of(affords);
    let mut rows = Vec::new();
    for line in lines(text, width, &allowance)? {
        rows.extend(line.wrap(width, &allowance)?);
    }
    Some(rows)
}

/// What a layout has written so far, and whether it may write more.
struct Allowance<'a> {
    /// Whether the layout may take that many rows holding that many bytes
    /// of text.
    affords: &'a dyn Fn(usize, usize) -> bool,
    rows: Cell<usize>,
    bytes: Cell<usize>,
}

impl<'a> Allowance<'a> {
    fn of(affords: &'a dyn Fn(usize, usize) -> bool) -> Self {
        Allowance {
            affords,
            rows: Cell::new(0),
            bytes: Cell::new(0),
        }
    }

    /// Whether `rows` more rows holding `bytes` more bytes of text are left,
    /// without taking them.
    fn covers(&self, rows: usize, bytes: usize) -> bool {
        (self.affords)(
            self.rows.get().saturating_add(rows),
            self.bytes.get().saturating_add(bytes),
        )
    }

    /// Take `row`, answering whether it was left.
    fn take(&self, row: &[Span<'static>]) -> bool {
        let bytes = bytes_of(row);
        let afforded = self.covers(1, bytes);
        self.rows.set(self.rows.get().saturating_add(1));
        self.bytes.set(self.bytes.get().saturating_add(bytes));
        afforded
    }
}

/// The bytes of text `spans` hold.
fn bytes_of(spans: &[Span<'static>]) -> usize {
    spans.iter().map(|span| span.content.len()).sum()
}

/// One line of plain text wrapped into `width` columns, with no markdown
/// read in it: the `*` in a bead's title is an asterisk its author typed,
/// and a title that came back bold with its asterisks eaten would be a name
/// `bdi` had rewritten.
pub(crate) fn wrapped(text: &str, width: usize) -> Vec<Vec<Span<'static>>> {
    plain_rows_within(text, width, &|_, _| true).unwrap_or_default()
}

/// Plain text wrapped into `width` columns as `wrapped` wraps a line, each
/// line it was written in on rows of its own, or nothing once `affords`
/// says the wrapping may not take the rows it is writing and the bytes of
/// text they hold.
pub(crate) fn plain_rows_within(
    text: &str,
    width: usize,
    affords: &dyn Fn(usize, usize) -> bool,
) -> Option<Vec<Vec<Span<'static>>>> {
    let allowance = Allowance::of(affords);
    let mut rows = Vec::new();
    for line in text.split('\n') {
        let line = Line {
            spans: vec![Span::raw(line.to_string())],
            ..Line::default()
        };
        rows.extend(line.wrap(width, &allowance)?);
    }
    Some(rows)
}

/// One line of the rendered text before it is wrapped: what it says, in
/// runs of one style, and what goes in front of its rows.
#[derive(Debug, Default)]
struct Line {
    /// What the first row starts with: the indent, and a list marker where
    /// the line opens an item.
    lead: String,
    /// What every row after the first starts with, so a wrapped item hangs
    /// under its own text rather than under its marker.
    hang: String,
    spans: Vec<Span<'static>>,
    /// Laid out by its author, as a line of code is: every space kept, and
    /// a row too wide broken between glyphs rather than at a space.
    verbatim: bool,
}

impl Line {
    /// The line in rows of `width` columns, wrapped at the spaces, or nothing
    /// once `allowance` cannot cover the rows. A word too wide for a
    /// row is broken between glyphs rather than lost.
    fn wrap(self, width: usize, allowance: &Allowance) -> Option<Vec<Vec<Span<'static>>>> {
        let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
        let mut row: Vec<Span<'static>> = Vec::new();
        let room = |rows: &Vec<Vec<Span<'static>>>| {
            let prefix = if rows.is_empty() {
                &self.lead
            } else {
                &self.hang
            };
            width.saturating_sub(columns_of(prefix)).max(1)
        };
        let later = width.saturating_sub(columns_of(&self.hang)).max(1);
        let flush = |rows: &mut Vec<Vec<Span<'static>>>, row: Vec<Span<'static>>| {
            let prefix = if rows.is_empty() {
                &self.lead
            } else {
                &self.hang
            };
            let mut prefixed = vec![Span::raw(prefix.clone())];
            prefixed.extend(row);
            let afforded = allowance.take(&prefixed);
            rows.push(prefixed);
            afforded
        };

        let words: Box<dyn Iterator<Item = Vec<Span<'static>>>> = if self.verbatim {
            Box::new(std::iter::once(self.spans.clone()))
        } else {
            Box::new(words(&self.spans))
        };
        for word in words {
            let mut word = if row.is_empty() {
                word
            } else if columns(&row) + 1 + columns(&word) <= room(&rows) {
                row.push(Span::raw(" "));
                row.extend(word);
                continue;
            } else if flush(&mut rows, std::mem::take(&mut row)) {
                word
            } else {
                return None;
            };
            if columns(&word) > room(&rows) {
                let pieces = 1 + (columns(&word) - room(&rows)).div_ceil(later);
                if !allowance.covers(pieces, bytes_of(&word)) {
                    return None;
                }
                let mut pieces = pieces_of(word, room(&rows), later, allowance)?;
                word = pieces.pop().unwrap_or_default();
                for piece in pieces {
                    if !flush(&mut rows, piece) {
                        return None;
                    }
                }
            }
            row = word;
        }
        flush(&mut rows, row).then_some(rows)
    }
}

/// The words of a line, each in the runs of style it was written in. A word
/// is what sits between spaces, whatever style changes happen inside it.
/// Each word is made only as the layout reaches it, so a layout that stops
/// at its allowance makes none of the words after.
fn words<'a>(spans: &'a [Span<'static>]) -> impl Iterator<Item = Vec<Span<'static>>> + 'a {
    let mut pieces = spans
        .iter()
        .flat_map(|span| {
            span.content
                .split(char::is_whitespace)
                .enumerate()
                .map(move |(n, piece)| (n > 0, piece, span.style))
        })
        .peekable();
    std::iter::from_fn(move || {
        let mut word: Vec<Span<'static>> = Vec::new();
        while let Some(&(after_a_space, piece, style)) = pieces.peek() {
            if after_a_space && !word.is_empty() {
                break;
            }
            pieces.next();
            if !piece.is_empty() {
                word.push(Span::styled(piece.to_string(), style));
            }
        }
        (!word.is_empty()).then_some(word)
    })
}

/// What a run of spans takes up on screen, in columns.
fn columns(spans: &[Span<'static>]) -> usize {
    spans.iter().map(Span::width).sum()
}

/// What a piece of text takes up on screen, in columns.
pub fn columns_of(text: &str) -> usize {
    Span::raw(text).width()
}

/// `word` broken between glyphs, never inside one, into pieces of at most
/// `first` columns and then at most `later` columns each, or nothing once
/// `allowance` cannot cover a row for each piece. Every piece holds at least
/// one glyph, so a glyph wider than its piece is still drawn.
fn pieces_of(
    word: Vec<Span<'static>>,
    first: usize,
    later: usize,
    allowance: &Allowance,
) -> Option<Vec<Vec<Span<'static>>>> {
    let mut pieces: Vec<Vec<Span<'static>>> = vec![Vec::new()];
    let mut limit = first;
    let mut used = 0;
    let mut holds_a_glyph = false;
    for span in word {
        let mut kept = String::new();
        for glyph in span.styled_graphemes(Style::default()) {
            let glyph = glyph.symbol;
            let width = columns_of(glyph);
            if holds_a_glyph && used + width > limit {
                let piece = pieces.last_mut().expect("there is always a piece");
                if !kept.is_empty() {
                    piece.push(Span::styled(std::mem::take(&mut kept), span.style));
                }
                if !allowance.covers(pieces.len() + 1, 0) {
                    return None;
                }
                pieces.push(Vec::new());
                limit = later;
                used = 0;
            }
            used += width;
            kept.push_str(glyph);
            holds_a_glyph = true;
        }
        if !kept.is_empty() {
            pieces
                .last_mut()
                .expect("there is always a piece")
                .push(Span::styled(kept, span.style));
        }
    }
    Some(pieces)
}

/// `bd show`'s own bullet.
const BULLET: &str = "• ";

/// The bar down the side of a quoted block.
const QUOTE: &str = "│ ";

/// What a rule is drawn with, across the room it has.
const RULE: char = '─';

/// The text as lines, before wrapping. A rule is as wide as `width`, which
/// is the one thing here that needs to know it.
///
/// Tables are parsed so that a table can be drawn as the rows its author
/// wrote, spaces and all: nothing here reads a table's cells, and with the
/// option off its rows arrive as prose and reflow into one.
///
/// Nothing, once `allowance` cannot cover the lines so far, each a row at
/// least, and the text they hold.
fn lines(text: &str, width: usize, allowance: &Allowance) -> Option<Vec<Line>> {
    let mut rendering = Rendering::new(width, allowance);
    let mut inside_table = false;
    for (event, source) in Parser::new_ext(text, Options::ENABLE_TABLES).into_offset_iter() {
        match event {
            Event::Start(Tag::Table(_)) => {
                inside_table = true;
                rendering.verbatim_block(&undented(&text[source]));
            }
            Event::End(TagEnd::Table) => inside_table = false,
            _ if inside_table => {}
            event => rendering.take(event),
        }
        if !rendering.within_allowance() {
            return None;
        }
    }
    rendering.close();
    Some(rendering.lines)
}

/// A table's source with what it sits inside taken off the front of each
/// line: a quote's bar and an item's indent are drawn from the line's own
/// prefix, and a space in front of a row says nothing inside a table.
fn undented(source: &str) -> String {
    source
        .lines()
        .map(|line| line.trim_start_matches([' ', '\t', '>']))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A list being rendered: what its next item is marked with.
#[derive(Debug)]
struct List {
    /// The next item's number, or none for a bulleted list.
    next: Option<u64>,
}

/// The lines so far, the one being written, and where the text arriving
/// goes: the styles it is in, innermost last, and what sits in front of it
/// on every row, outermost first.
struct Rendering<'a> {
    width: usize,
    allowance: &'a Allowance<'a>,
    lines: Vec<Line>,
    current: Option<Line>,
    /// The line being written is an item's first, with nothing said on it
    /// yet, so the item's own paragraph joins it rather than opening a block.
    fresh: bool,
    styles: Vec<Style>,
    prefixes: Vec<String>,
    lists: Vec<List>,
    links: Vec<String>,
    /// The bytes of the destinations `links` holds until their links close.
    held: usize,
    /// The bytes of text the lines hold, with what goes in front of them.
    written: usize,
}

impl<'a> Rendering<'a> {
    fn new(width: usize, allowance: &'a Allowance<'a>) -> Self {
        Rendering {
            width,
            allowance,
            lines: Vec::new(),
            current: None,
            fresh: false,
            styles: Vec::new(),
            prefixes: Vec::new(),
            lists: Vec::new(),
            links: Vec::new(),
            held: 0,
            written: 0,
        }
    }

    /// Whether `allowance` covers the lines so far, each a row at least,
    /// and the text they and the held destinations hold.
    fn within_allowance(&self) -> bool {
        self.allowance
            .covers(self.lines.len(), self.written + self.held)
    }

    fn take(&mut self, event: Event<'_>) {
        match event {
            Event::Start(Tag::Paragraph) if self.fresh => self.fresh = false,
            Event::Start(Tag::Paragraph | Tag::HtmlBlock) => self.open_block(),
            Event::End(TagEnd::Paragraph | TagEnd::HtmlBlock) => self.close(),
            Event::Start(Tag::Heading { .. }) => {
                self.open_block();
                self.push_style(palette::HEADING);
            }
            Event::End(TagEnd::Heading(_)) => {
                self.styles.pop();
                self.close();
            }
            Event::Start(Tag::CodeBlock(_)) => {
                self.open_block();
                self.line().verbatim = true;
                self.styles.push(self.style().patch(palette::CODE));
            }
            Event::End(TagEnd::CodeBlock) => {
                self.styles.pop();
                self.close();
            }
            Event::Start(Tag::BlockQuote(_)) => {
                self.close();
                self.prefixes.push(QUOTE.to_string());
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                self.close();
                self.prefixes.pop();
            }
            Event::Start(Tag::List(first)) => {
                if self.lists.is_empty() {
                    self.separate();
                } else {
                    self.close();
                }
                self.lists.push(List { next: first });
            }
            Event::End(TagEnd::List(_)) => {
                self.close();
                self.lists.pop();
            }
            Event::Start(Tag::Item) => self.open_item(),
            Event::End(TagEnd::Item) => {
                self.close();
                self.prefixes.pop();
            }
            Event::Start(Tag::Emphasis) => self.push_style(palette::EMPHASIS),
            Event::Start(Tag::Strong) => self.push_style(palette::STRONG),
            Event::End(TagEnd::Emphasis | TagEnd::Strong) => {
                self.styles.pop();
            }
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                self.push_style(palette::LINK);
                self.held += dest_url.len();
                self.links.push(dest_url.to_string());
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                self.styles.pop();
                let destination = self.links.pop().unwrap_or_default();
                self.held -= destination.len();
                self.say(&format!(" ({destination})"));
            }
            Event::Code(said) => {
                let style = self.style().patch(palette::CODE);
                self.say_in(&said, style);
            }
            Event::Text(said)
            | Event::Html(said)
            | Event::InlineHtml(said)
            | Event::InlineMath(said)
            | Event::DisplayMath(said)
            | Event::FootnoteReference(said) => self.say(&said),
            Event::SoftBreak => self.say(" "),
            Event::HardBreak => self.break_line(),
            Event::Rule => {
                self.open_block();
                self.line().verbatim = true;
                let room = self.width.saturating_sub(columns_of(&self.indent()));
                self.say(&RULE.to_string().repeat(room));
                self.close();
            }
            Event::TaskListMarker(done) => self.say(if done { "[x] " } else { "[ ] " }),
            Event::Start(_) | Event::End(_) => {}
        }
    }

    /// What every row of the text arriving starts with.
    fn indent(&self) -> String {
        self.prefixes.concat()
    }

    /// The style the text arriving is in.
    fn style(&self) -> Style {
        self.styles.last().copied().unwrap_or_default()
    }

    /// A palette slot patched over whatever the text round it is in, so a
    /// weight composes onto the page's own tone rather than replacing it.
    fn push_style(&mut self, style: Style) {
        self.styles.push(self.style().patch(style));
    }

    /// Start a block of its own: a blank line between it and whatever came
    /// before, and a fresh line for it.
    fn open_block(&mut self) {
        self.separate();
        let indent = self.indent();
        self.current = Some(Line {
            lead: indent.clone(),
            hang: indent,
            spans: Vec::new(),
            verbatim: false,
        });
    }

    /// A block of its own, drawn as its author laid it out: every space
    /// kept, and a line of it a row on the screen. A block opening an item
    /// joins the line the marker is on, as an item's paragraph does.
    fn verbatim_block(&mut self, said: &str) {
        if self.fresh {
            self.fresh = false;
        } else {
            self.open_block();
        }
        self.line().verbatim = true;
        self.say(said);
    }

    /// End the line being written, and set a blank line between it and the
    /// block to come — unless nothing has been written yet.
    fn separate(&mut self) {
        self.close();
        if !self.lines.is_empty() {
            let indent = self.indent();
            self.keep(Line {
                lead: indent.trim_end().to_string(),
                hang: indent,
                spans: Vec::new(),
                verbatim: false,
            });
        }
    }

    /// Start an item: its marker on the first row, and every row after it
    /// hanging under the text rather than the marker.
    fn open_item(&mut self) {
        self.close();
        let marker = match self.lists.last_mut() {
            Some(List { next: Some(n) }) => {
                *n += 1;
                format!("{}. ", *n - 1)
            }
            _ => BULLET.to_string(),
        };
        let lead = format!("{}{marker}", self.indent());
        self.prefixes.push(" ".repeat(columns_of(&marker)));
        self.current = Some(Line {
            lead,
            hang: self.indent(),
            spans: Vec::new(),
            verbatim: false,
        });
        self.fresh = true;
    }

    /// End the line being written, where there is one.
    fn close(&mut self) {
        if let Some(line) = self.current.take() {
            self.keep(line);
        }
        self.fresh = false;
    }

    /// Add `line` to the lines so far.
    fn keep(&mut self, line: Line) {
        self.written += line.lead.len() + line.hang.len();
        self.lines.push(line);
    }

    /// End the line being written and carry on under it, laid out the same
    /// way.
    fn break_line(&mut self) {
        let (hang, verbatim) = {
            let line = self.line();
            (line.hang.clone(), line.verbatim)
        };
        self.close();
        self.current = Some(Line {
            lead: hang.clone(),
            hang,
            spans: Vec::new(),
            verbatim,
        });
    }

    /// The line being written, opened if nothing is.
    fn line(&mut self) -> &mut Line {
        let line = match self.current.take() {
            Some(line) => line,
            None => {
                let indent = self.indent();
                Line {
                    lead: indent.clone(),
                    hang: indent,
                    spans: Vec::new(),
                    verbatim: false,
                }
            }
        };
        self.current.insert(line)
    }

    fn say(&mut self, said: &str) {
        let style = self.style();
        self.say_in(said, style);
    }

    /// `said` in `style`, a line break in it a row break on the screen. A
    /// line break at the very end closes the line without opening an empty
    /// one under it, which is how a code block's last line ends. It stops
    /// once `allowance` cannot cover the lines so far, since one table
    /// arrives as all its lines at once.
    fn say_in(&mut self, said: &str, style: Style) {
        let mut lines = said.split('\n').enumerate().peekable();
        while let Some((n, line)) = lines.next() {
            let last = lines.peek().is_none();
            if n > 0 && !(last && line.is_empty()) {
                self.break_line();
                if !self.within_allowance() {
                    return;
                }
            }
            if !line.is_empty() {
                self.written += line.len();
                self.line()
                    .spans
                    .push(Span::styled(line.to_string(), style));
                self.fresh = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use ratatui::style::{Color, Modifier};

    /// The words of each row, for a test that is not about style.
    fn words(rows: &[Vec<Span<'static>>]) -> Vec<String> {
        rows.iter()
            .map(|row| row.iter().map(|span| span.content.as_ref()).collect())
            .collect()
    }

    /// Text with no markdown in it draws as it always has: wrapped at the
    /// spaces, and a blank line a blank row.
    #[test]
    fn plain_text_wraps_at_a_space_and_keeps_its_blank_lines() {
        assert_eq!(
            words(&rows("one two three\nfour\n\nfive", 9)),
            ["one two", "three", "four", "", "five"]
        );
    }

    /// What a layout may take: `most` bytes of text, in no more than `rows`
    /// rows.
    fn at_most(rows: usize, most: usize) -> impl Fn(usize, usize) -> bool {
        move |taken, bytes| taken <= rows && bytes <= most
    }

    /// A text laid out within what it may take is laid out as it always is.
    #[test]
    fn a_text_within_what_it_may_take_is_laid_out_whole() {
        let text = "Ebb at *noon*, [chart](https://example.com/tide)\n\n---\n\n> Slack";
        assert_eq!(
            rows_within(text, 30, &at_most(100, 10_000)),
            Some(rows(text, 30))
        );
    }

    /// Links written out at a narrow width take many rows of few bytes each,
    /// so the layout stops at the rows it may take as well as the bytes.
    #[test]
    fn links_that_wrap_to_more_rows_than_it_may_take_stop_the_layout() {
        let text = format!(
            "{}\n\n[r]: https://example.com/{}",
            "[a][r] ".repeat(1_000),
            "x".repeat(30)
        );
        assert_eq!(rows_within(&text, 10, &at_most(1_000, 1_000_000)), None);
    }

    /// A word too wide for a row is split into a row for every piece, and
    /// the layout stops where it may not take that many rows.
    #[test]
    fn a_word_split_into_more_rows_than_it_may_take_stops_the_layout() {
        assert_eq!(
            rows_within(&"x".repeat(10_000), 1, &at_most(100, 1_000_000)),
            None
        );
    }

    /// Many short links to one long destination write the destination out
    /// for every link, so the layout stops once it would take more than it
    /// may, however little the text it is laid out from holds.
    #[test]
    fn links_that_write_a_long_destination_out_many_times_stop_the_layout() {
        let text = format!(
            "{}\n\n[r]: https://example.com/{}",
            "[a][r] ".repeat(1_000),
            "x".repeat(1_000)
        );
        assert!(text.len() < 10_000);
        assert_eq!(rows_within(&text, 80, &at_most(10_000, 100_000)), None);
    }

    /// Images nested in one another each hold their destination until they
    /// close, so the layout stops once the destinations it holds would take
    /// more than it may, before any of them is written out.
    #[test]
    fn nested_images_stop_the_layout_at_the_destinations_they_hold() {
        let deep = 3_000;
        let text = format!(
            "{}x{}\n\n[r]: https://example.com/{}",
            "![".repeat(deep),
            "][r]".repeat(deep),
            "x".repeat(10)
        );
        let asked = Cell::new(0);
        let affords = |rows, bytes| {
            asked.set(asked.get() + 1);
            at_most(10_000, 10_000)(rows, bytes)
        };
        assert_eq!(rows_within(&text, 80, &affords), None);
        assert!(asked.get() < 1_000, "asked {} times", asked.get());
    }

    /// Short paragraphs are each a row and a blank row under it, so many of
    /// them lay out to more rows than they hold bytes. The layout stops
    /// once the rows it has kept would take more than it may, rather than
    /// laying the whole text out first.
    #[test]
    fn many_short_paragraphs_stop_the_layout_at_the_rows_it_may_take() {
        let text = "a\n\n".repeat(100_000);
        let asked = Cell::new(0);
        let affords = |rows, bytes| {
            asked.set(asked.get() + 1);
            at_most(100, usize::MAX)(rows, bytes)
        };
        assert_eq!(rows_within(&text, 80, &affords), None);
        assert!(asked.get() < 1_000, "asked {} times", asked.get());
    }

    /// A word broken across rows takes only the rows its pieces fill, so a
    /// word filling exactly the rows left is laid out.
    #[test]
    fn a_word_filling_exactly_the_rows_left_is_laid_out() {
        assert_eq!(
            words(&rows_within("abcdefgh", 4, &at_most(2, usize::MAX)).unwrap_or_default()),
            ["abcd", "efgh"]
        );
    }

    /// A table arrives whole and is drawn a line of it a row, so the layout
    /// stops once the rows it has kept would take more than it may, rather
    /// than writing out every line of the table first.
    #[test]
    fn a_long_table_stops_the_layout_at_the_rows_it_may_take() {
        let text = format!("| a |\n|---|\n{}", "| b |\n".repeat(100_000));
        let most_asked = Cell::new(0);
        let affords = |rows, bytes| {
            most_asked.set(most_asked.get().max(rows));
            at_most(100, usize::MAX)(rows, bytes)
        };
        assert_eq!(rows_within(&text, 80, &affords), None);
        assert!(
            most_asked.get() <= 101,
            "asked for {} rows",
            most_asked.get()
        );
    }

    /// A quote nested deeper than the window is wide draws its bars in
    /// front of every glyph, so the wrapping stops once it would take more
    /// than it may.
    #[test]
    fn a_quote_nested_past_the_width_stops_the_wrapping() {
        let text = format!("{} {}", ">".repeat(100), "x".repeat(1_000));
        assert!(text.len() < 10_000);
        assert_eq!(rows_within(&text, 20, &at_most(10_000, 100_000)), None);
    }

    /// A line's bars are built once for the line, however many spans it
    /// holds, so a quote nested deep and full of emphasis is refused at once
    /// rather than after building its bars for every span.
    #[test]
    fn a_deep_quote_builds_its_bars_once_a_line() {
        let text = format!("{} {}", ">".repeat(10_000), "*a* ".repeat(10_000));
        let started = std::time::Instant::now();
        assert_eq!(rows_within(&text, 80, &at_most(10, 1_000_000)), None);
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(5), "took {took:?}");
    }

    /// An author hard-wraps a description for `bd show`, and the window is
    /// wider than that: a line break inside a paragraph is a space, as
    /// CommonMark reads it, so the paragraph fills the width it is given.
    #[test]
    fn a_hard_wrapped_paragraph_fills_the_width_it_is_given() {
        assert_eq!(
            words(&rows("one two\nthree four\nfive", 14)),
            ["one two three", "four five"]
        );
    }

    /// A break the author asked for is not one the layout put there, so two
    /// spaces at the end of a line, or a backslash, still breaks the row.
    #[test]
    fn a_hard_break_still_breaks_the_row() {
        assert_eq!(words(&rows("one  \ntwo", 20)), ["one", "two"]);
        assert_eq!(words(&rows("one\\\ntwo", 20)), ["one", "two"]);
    }

    /// A table is laid out by its author, column under column, and reflowing
    /// it would close every gap that lines it up. It is drawn as written.
    #[test]
    fn a_table_keeps_the_rows_and_the_spacing_its_author_wrote() {
        assert_eq!(
            words(&rows("| name  | n |\n| ----- | - |\n| x     | 1 |", 40)),
            ["| name  | n |", "| ----- | - |", "| x     | 1 |"]
        );
    }

    /// A table inside a quote or an item is barred and indented by the rows
    /// it is drawn on, so its source is drawn carrying neither.
    #[test]
    fn a_table_inside_a_quote_or_an_item_is_not_marked_twice() {
        assert_eq!(
            words(&rows("> | a | b |\n> | - | - |", 40)),
            ["│ | a | b |", "│ | - | - |"]
        );
        assert_eq!(
            words(&rows("- x\n\n  | a | b |\n  | - | - |", 40)),
            ["• x", "", "  | a | b |", "  | - | - |"]
        );
    }

    /// A table is what an item is made of as readily as a paragraph is, and
    /// an item whose first block is one keeps its marker on the table's
    /// first row rather than on a row of its own.
    #[test]
    fn a_table_opening_an_item_sits_on_the_marker_row() {
        assert_eq!(
            words(&rows("- | a | b |\n  | - | - |", 40)),
            ["• | a | b |", "  | - | - |"]
        );
    }

    /// A table sits in the prose round it the way any other block does.
    #[test]
    fn a_table_stands_clear_of_the_prose_either_side_of_it() {
        assert_eq!(
            words(&rows("said\n\n| a |\n| - |\n\nafter", 20)),
            ["said", "", "| a |", "| - |", "", "after"]
        );
    }

    /// A bead's title is not prose, and what looks like markdown in one is
    /// what its author typed: a name that came back bold with its asterisks
    /// eaten is a name `bdi` rewrote. It wraps at the spaces all the same.
    #[test]
    fn a_wrapped_line_keeps_the_marks_markdown_would_have_read() {
        assert_eq!(
            words(&wrapped("the *sole* `Changes` adapter", 12)),
            ["the *sole*", "`Changes`", "adapter"]
        );
    }

    /// The style the word was drawn in, wherever it is on the screen.
    fn style_of(rows: &[Vec<Span<'static>>], word: &str) -> Style {
        rows.iter()
            .flatten()
            .find(|span| span.content == word)
            .unwrap_or_else(|| panic!("{word:?} is drawn: {rows:#?}"))
            .style
    }

    /// A word exactly as wide as the row is a word that fits, not one to
    /// break.
    #[test]
    fn a_word_exactly_as_wide_as_the_row_is_not_broken() {
        assert_eq!(words(&rows("abcd", 4)), ["abcd"]);
        assert_eq!(words(&rows("abcd efgh", 4)), ["abcd", "efgh"]);
    }

    /// A word wider than the window is the one thing that cannot wrap at a
    /// space, and it is broken between glyphs rather than lost.
    #[test]
    fn a_word_wider_than_the_window_is_broken_rather_than_lost() {
        assert_eq!(words(&rows("abcdefghij", 4)), ["abcd", "efgh", "ij"]);
    }

    /// A glyph made of several characters, such as an emoji joined from
    /// others or a letter with a combining accent, is never split across
    /// rows.
    #[test]
    fn a_word_is_never_broken_inside_a_glyph() {
        let coder = "\u{1F469}\u{200D}\u{1F4BB}";
        assert_eq!(words(&rows(&format!("ab{coder}"), 2)), ["ab", coder]);
        assert_eq!(words(&rows("abe\u{301}cd", 3)), ["abe\u{301}", "cd"]);
    }

    /// A word far wider than the window is broken in one pass along it, so
    /// the window is drawn as soon for a long word as for long prose.
    #[test]
    fn a_word_many_rows_long_is_broken_into_full_rows() {
        let word = "ab".repeat(200_000);
        let rows = rows(&word, 60);

        assert_eq!(rows.len(), 400_000 / 60 + 1);
        assert!(words(&rows)[..rows.len() - 1]
            .iter()
            .all(|row| row.len() == 60));
        assert_eq!(words(&rows).concat(), word);
    }

    /// A word broken in a list item hangs under the item's text, so the
    /// first piece of it has the room after the marker and every later
    /// piece the room after the hang.
    #[test]
    fn a_word_broken_in_a_list_item_hangs_under_the_item() {
        assert_eq!(
            words(&rows("- abcdefghij", 6)),
            ["• abcd", "  efgh", "  ij"]
        );
    }

    /// A word whose style changes part way through is still one word: it
    /// wraps as a whole, never at the change of style.
    #[test]
    fn a_word_styled_in_parts_wraps_as_one_word() {
        assert_eq!(words(&rows("aa **bb**cc dd", 6)), ["aa", "bbcc", "dd"]);
    }

    /// A word styled in parts that is too wide for the row is broken where
    /// the row runs out, even when that is exactly where its style changes.
    #[test]
    fn a_word_styled_in_parts_is_broken_where_the_row_runs_out() {
        assert_eq!(words(&rows("**ab**cd", 2)), ["ab", "cd"]);
    }

    /// A heading is set apart: its marks are gone, it is bold, and it stands
    /// clear of the prose either side of it.
    #[test]
    fn a_heading_is_bold_without_its_marks_and_stands_clear_of_the_prose() {
        let rows = rows("said\n## Shape\nprose", 20);

        assert_eq!(words(&rows), ["said", "", "Shape", "", "prose"]);
        assert!(style_of(&rows, "Shape")
            .add_modifier
            .contains(Modifier::BOLD));
        assert!(!style_of(&rows, "prose")
            .add_modifier
            .contains(Modifier::BOLD));
    }

    /// A bullet is `bd show`'s own, and an item too wide for a row hangs
    /// under its text rather than under its bullet.
    #[test]
    fn a_list_item_has_a_bullet_and_hangs_under_its_text() {
        assert_eq!(
            words(&rows("- one two three\n- four", 9)),
            ["• one two", "  three", "• four"]
        );
    }

    /// An item written over two lines of source is one item, and it reflows
    /// as one.
    #[test]
    fn an_item_broken_over_two_source_lines_is_one_item() {
        assert_eq!(words(&rows("- one\n  two", 9)), ["• one two"]);
    }

    /// An item with a paragraph of its own under it keeps that paragraph
    /// under its text, a blank row between.
    #[test]
    fn an_items_second_paragraph_sits_under_its_text() {
        assert_eq!(words(&rows("- a\n\n  b", 9)), ["• a", "", "  b"]);
    }

    #[test]
    fn a_nested_list_is_indented_under_its_item() {
        assert_eq!(words(&rows("- a\n  - b", 10)), ["• a", "  • b"]);
    }

    #[test]
    fn a_numbered_list_keeps_its_numbers() {
        assert_eq!(words(&rows("3. a\n4. b", 10)), ["3. a", "4. b"]);
    }

    /// A code span is in a tone of its own, and the words round it are not.
    #[test]
    fn a_code_span_is_drawn_in_its_own_tone() {
        let rows = rows("see `wrap` here", 20);

        assert_eq!(words(&rows), ["see wrap here"]);
        assert_eq!(style_of(&rows, "wrap").fg, Some(Color::Cyan));
        assert_eq!(style_of(&rows, "see").fg, None);
    }

    #[test]
    fn emphasis_is_italic() {
        let rows = rows("a *soft* word", 20);

        assert_eq!(words(&rows), ["a soft word"]);
        assert!(style_of(&rows, "soft")
            .add_modifier
            .contains(Modifier::ITALIC));
        assert!(!style_of(&rows, "word")
            .add_modifier
            .contains(Modifier::ITALIC));
    }

    #[test]
    fn strong_emphasis_is_bold() {
        let rows = rows("a **hard** word", 20);

        assert_eq!(words(&rows), ["a hard word"]);
        assert!(style_of(&rows, "hard")
            .add_modifier
            .contains(Modifier::BOLD));
        assert!(!style_of(&rows, "word")
            .add_modifier
            .contains(Modifier::BOLD));
    }

    /// A code block is drawn line for line, in the code tone.
    #[test]
    fn a_code_block_keeps_its_lines_in_the_code_tone() {
        let rows = rows("said\n\n```\nlet x = 1;\nlet y;\n```", 20);

        assert_eq!(words(&rows), ["said", "", "let x = 1;", "let y;"]);
        assert_eq!(style_of(&rows, "let x = 1;").fg, Some(Color::Cyan));
    }

    /// Code is laid out by its author, so a code block keeps every space it
    /// was written with: its indentation, and the gaps that line things up.
    #[test]
    fn a_code_block_keeps_its_indentation_and_spacing() {
        assert_eq!(
            words(&rows("```\nif x {\n    run();\n}\n```", 20)),
            ["if x {", "    run();", "}"]
        );
        assert_eq!(words(&rows("```\nname   value\n```", 20)), ["name   value"]);
    }

    /// A line of code wider than the window is broken between glyphs, spaces
    /// and all, rather than re-wrapped at its spaces.
    /// A blank line inside a code block is a blank row, and the block's own
    /// last line break does not open an empty row under it.
    #[test]
    fn a_code_block_keeps_a_blank_line_and_ends_without_one() {
        assert_eq!(
            words(&rows("```\nfn a() {}\n\nfn b() {}\n```\nafter", 20)),
            ["fn a() {}", "", "fn b() {}", "", "after"]
        );
    }

    #[test]
    fn a_wide_line_of_code_is_broken_between_glyphs_with_its_spaces_kept() {
        assert_eq!(words(&rows("```\na  b  c\n```", 4)), ["a  b", "  c"]);
    }

    /// A quote keeps its bar, on every row of it.
    #[test]
    fn a_block_quote_is_barred_on_every_row() {
        assert_eq!(words(&rows("> one two three", 9)), ["│ one two", "│ three"]);
    }

    /// A link's destination is text the author wrote, and it is kept.
    #[test]
    fn a_link_keeps_its_destination() {
        assert_eq!(
            words(&rows("[bd](https://x.y) here", 30)),
            ["bd (https://x.y) here"]
        );
    }

    /// And its text is somewhere to go, which an underline says wherever it
    /// is drawn: on the link's own words and not on the prose round them.
    #[test]
    fn a_link_is_underlined_and_the_prose_round_it_is_not() {
        let rows = rows("[bd](https://x.y) here", 30);

        assert!(style_of(&rows, "bd")
            .add_modifier
            .contains(Modifier::UNDERLINED));
        assert!(!style_of(&rows, "here")
            .add_modifier
            .contains(Modifier::UNDERLINED));
    }

    #[test]
    fn a_rule_is_a_row_of_line() {
        assert_eq!(
            words(&rows("a\n\n---\n\nb", 6)),
            ["a", "", "──────", "", "b"]
        );
    }

    /// A renderer that drops text is worse than none: what is not markdown,
    /// or is broken markdown, is drawn as written.
    #[test]
    fn what_is_not_markdown_is_drawn_as_written() {
        for said in [
            "**unclosed and <path> and a | b",
            "bd -C <path> --readonly show <id>",
            "~~struck~~ and snake_case_name and 5 * 3 * 2",
            "<b>tag</b> and a&b and &c",
        ] {
            assert_eq!(words(&rows(said, 60)), [said], "{said:?}");
        }
    }
}
