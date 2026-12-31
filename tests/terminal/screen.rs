//! What a terminal shows for the bytes written to it: every cell with its
//! text, its colours and its attributes, and the cursor where one is shown.
//!
//! Two programs can draw one screen with different bytes, so a test comparing
//! two of them compares this. Whatever a reader could not see is left out of a
//! cell: two spellings of one colour are the same colour, and the colour of
//! text is no part of a cell with no text in it.
//!
//! A sequence this does not know is kept in [`Screen::not_understood`] rather
//! than passed over, because what it did to the screen is then unknown too.

use std::collections::BTreeSet;
use std::sync::Arc;

use ratatui::style::{Color, Modifier};
use ratatui::text::Span;

/// The sixteen named colours are the first of the 256, so each is only ever
/// [`Color::Indexed`] here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    pub text: Color,
    pub background: Color,
    pub underline: Color,
    pub attributes: Modifier,
    /// Where a link on the cell goes.
    pub link: Option<Arc<str>>,
}

const PLAIN: Look = Look {
    text: Color::Reset,
    background: Color::Reset,
    underline: Color::Reset,
    attributes: Modifier::empty(),
    link: None,
};

/// What draws something of its text's colour on a cell with no text in it.
const SHOWN_WITHOUT_TEXT: Modifier = Modifier::UNDERLINED
    .union(Modifier::CROSSED_OUT)
    .union(Modifier::REVERSED);

/// One cell. The second cell of a wide character has no text at all, where a
/// blank one has a space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    pub look: Look,
}

impl Cell {
    /// What erasing leaves, which takes the background in force.
    fn erased(look: &Look) -> Self {
        Self {
            text: " ".into(),
            look: Look {
                background: look.background,
                ..PLAIN
            },
        }
    }

    fn as_seen(&self) -> Self {
        let mut seen = self.clone();
        let look = &mut seen.look;
        if seen.text == " " {
            look.attributes -= Modifier::ITALIC;
        }
        let shows = look.attributes.intersection(SHOWN_WITHOUT_TEXT);
        if seen.text == " " && shows.is_empty() {
            look.text = Color::Reset;
            look.attributes = Modifier::empty();
        }
        // Reversed, it is filled with the colour its text would have had, as
        // a background of that colour fills it.
        if seen.text == " " && shows == Modifier::REVERSED {
            look.background = look.text;
            // Weight is for what is written, and the terminal's own colour
            // has no brighter one that it could change this to.
            if look.text == Color::Reset {
                look.attributes -= Modifier::BOLD;
            }
            if look.text != Color::Reset && look.attributes == Modifier::REVERSED {
                look.attributes = Modifier::empty();
            }
            look.text = Color::Reset;
        }
        if !look.attributes.contains(Modifier::UNDERLINED) {
            look.underline = Color::Reset;
        }
        seen
    }
}

/// What a reader sees: the cells, the cursor's row and column where it is
/// shown, and which of the terminal's two screens they are on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub is_alternate: bool,
    pub rows: Vec<Vec<Cell>>,
    pub cursor: Option<(usize, usize)>,
}

impl Seen {
    pub fn row(&self, row: usize) -> String {
        let text: String = self.rows[row].iter().map(|cell| &*cell.text).collect();
        text.trim_end().to_string()
    }

    pub fn text(&self) -> String {
        let rows: Vec<String> = (0..self.rows.len()).map(|row| self.row(row)).collect();
        rows.join("\n")
    }
}

pub struct Screen {
    rows: usize,
    columns: usize,
    cells: Vec<Vec<Cell>>,
    beneath: Option<Beneath>,
    at: (usize, usize),
    /// Set once the last column is written: the next character goes on the
    /// next row, and until then the cursor stays where it is.
    wraps_next: bool,
    saved: Saved,
    look: Look,
    cursor_shown: bool,
    /// What was shown when a frame was begun that is to be shown whole, until
    /// it is.
    held: Option<Seen>,
    /// The start of a sequence or character whose end has not arrived.
    unfinished: Vec<u8>,
    not_understood: BTreeSet<String>,
}

/// The ordinary screen, while the alternate one is up. Each has a saved cursor
/// of its own, and going to the alternate one saves the ordinary one's.
struct Beneath {
    cells: Vec<Vec<Cell>>,
    saved: Saved,
}

/// What saving the cursor keeps.
#[derive(Clone)]
struct Saved {
    at: (usize, usize),
    look: Look,
}

const AT_THE_START: Saved = Saved {
    at: (0, 0),
    look: PLAIN,
};

const ESC: u8 = 0x1b;

/// The modes that change what a terminal reports, and nothing about what is on
/// it: blinking the cursor, the mouse's, focus and pasting.
const MODES_THAT_DRAW_NOTHING: [&str; 8] =
    ["12", "1000", "1002", "1003", "1004", "1006", "1015", "2004"];

impl Screen {
    pub fn new(rows: u16, columns: u16) -> Self {
        let (rows, columns) = (rows.into(), columns.into());
        Self {
            rows,
            columns,
            cells: blank(rows, columns),
            beneath: None,
            at: (0, 0),
            wraps_next: false,
            saved: AT_THE_START,
            look: PLAIN,
            cursor_shown: true,
            held: None,
            unfinished: Vec::new(),
            not_understood: BTreeSet::new(),
        }
    }

    pub fn seen(&self) -> Seen {
        if let Some(held) = &self.held {
            return held.clone();
        }
        Seen {
            is_alternate: self.beneath.is_some(),
            rows: self
                .cells
                .iter()
                .map(|row| row.iter().map(Cell::as_seen).collect())
                .collect(),
            cursor: self.cursor_shown.then_some(self.at),
        }
    }

    /// Whether a sequence or a frame has been begun and not ended, which has
    /// yet to change what is shown.
    pub fn is_unfinished(&self) -> bool {
        self.held.is_some() || !self.unfinished.is_empty()
    }

    /// Every sequence written that this does not know, as Rust would spell it.
    pub fn not_understood(&self) -> &BTreeSet<String> {
        &self.not_understood
    }

    /// Change size as a terminal does, keeping what still fits.
    pub fn resize(&mut self, rows: u16, columns: u16) {
        (self.rows, self.columns) = (rows.into(), columns.into());
        let beneath = self.beneath.as_mut().map(|beneath| &mut beneath.cells);
        for cells in std::iter::once(&mut self.cells).chain(beneath) {
            cells.resize(self.rows, Vec::new());
            for row in cells {
                // A wide character loses its first cell with its second.
                if row
                    .get(self.columns)
                    .is_some_and(|cell| cell.text.is_empty())
                {
                    row[self.columns - 1].text = " ".into();
                }
                row.resize(self.columns, Cell::erased(&PLAIN));
            }
        }
        self.move_to(self.at.0, self.at.1);
    }

    pub fn take(&mut self, written: &[u8]) {
        let mut waiting = std::mem::take(&mut self.unfinished);
        waiting.extend_from_slice(written);
        let mut rest = &waiting[..];
        while let Some(length) = length_of_the_first(rest) {
            let (first, after) = rest.split_at(length);
            self.obey(first);
            rest = after;
        }
        self.unfinished = rest.to_vec();
    }

    fn obey(&mut self, one: &[u8]) {
        let understood = match one {
            [ESC, b'[', inside @ .., end] => self.control(inside, *end),
            [ESC, b']', inside @ ..] => self.operating_system_command(without_its_end(inside)),
            // A question about what pictures the terminal draws.
            [ESC, b'_', inside @ ..] => inside.starts_with(b"G") && super::contains(inside, b"a=q"),
            [ESC, b'7'] => {
                self.saved = self.cursor();
                true
            }
            [ESC, b'8'] => {
                self.put_back(self.saved.clone());
                true
            }
            [ESC, ..] => false,
            [b'\r'] => {
                self.move_to(self.at.0, 0);
                true
            }
            [b'\n'] => {
                self.next_row();
                true
            }
            [0x08] => {
                self.move_to(self.at.0, self.at.1.saturating_sub(1));
                true
            }
            [0x07] => true,
            [byte] if *byte < 0x20 || *byte == 0x7f => false,
            text => {
                self.write(&String::from_utf8_lossy(text));
                true
            }
        };
        if !understood {
            self.not_understood.insert(one.escape_ascii().to_string());
        }
    }

    fn write(&mut self, character: &str) {
        let width = Span::raw(character).width();
        if width == 0 {
            // It joins the character before it, which is under the cursor
            // where the row has just been filled, and has two cells where it
            // is a wide one.
            let (row, column) = self.at;
            let mut before = column.saturating_sub(usize::from(!self.wraps_next));
            if self.cells[row][before].text.is_empty() {
                before = before.saturating_sub(1);
            }
            self.cells[row][before].text.push_str(character);
            return;
        }
        if self.wraps_next || self.at.1 + width > self.columns {
            self.next_row();
            self.at.1 = 0;
        }
        let (row, column) = self.at;
        self.part_a_wide_character(row, column);
        self.part_a_wide_character(row, column + width);
        for beside in 0..width {
            if let Some(cell) = self.cells[row].get_mut(column + beside) {
                *cell = Cell {
                    text: if beside == 0 { character } else { "" }.into(),
                    look: self.look.clone(),
                };
            }
        }
        self.wraps_next = column + width >= self.columns;
        self.at.1 = (column + width).min(self.columns - 1);
    }

    /// Blank the wide character that `column` is the second cell of, which
    /// writing there takes half of.
    fn part_a_wide_character(&mut self, row: usize, column: usize) {
        let cells = &mut self.cells[row];
        if column == 0 || cells.get(column).is_none_or(|cell| !cell.text.is_empty()) {
            return;
        }
        for half in [column - 1, column] {
            cells[half].text = " ".into();
        }
    }

    fn cursor(&self) -> Saved {
        Saved {
            at: self.at,
            look: self.look.clone(),
        }
    }

    fn put_back(&mut self, saved: Saved) {
        self.look = saved.look;
        self.move_to(saved.at.0, saved.at.1);
    }

    fn move_to(&mut self, row: usize, column: usize) {
        self.at = (row.min(self.rows - 1), column.min(self.columns - 1));
        self.wraps_next = false;
    }

    fn next_row(&mut self) {
        if self.at.0 + 1 == self.rows {
            self.cells.remove(0);
            self.cells
                .push(vec![Cell::erased(&self.look); self.columns]);
        }
        self.move_to(self.at.0 + 1, self.at.1);
    }

    fn control(&mut self, inside: &[u8], end: u8) -> bool {
        let Ok(inside) = std::str::from_utf8(inside) else {
            return false;
        };
        if let Some(modes) = inside.strip_prefix('?') {
            return match end {
                b'h' | b'l' => modes.split(';').all(|mode| self.mode(mode, end == b'h')),
                // Whether a mode is known, or a keyboard's.
                b'p' | b'u' => true,
                _ => false,
            };
        }
        if end == b'm' {
            return self.look_like(inside);
        }
        // What the terminal is, and where its cursor is.
        if matches!(
            (inside, end),
            ("" | "0" | ">" | ">0", b'c') | ("5" | "6", b'n')
        ) {
            return true;
        }
        let Some(asked) = numbers(inside) else {
            return false;
        };
        let number = |at: usize| asked.get(at).copied().flatten();
        let many = number(0).unwrap_or(1).max(1);
        let place = |at: usize| number(at).unwrap_or(1).max(1) - 1;
        let (row, column) = self.at;
        match end {
            b'H' | b'f' => self.move_to(place(0), place(1)),
            b'A' => self.move_to(row.saturating_sub(many), column),
            b'B' => self.move_to(row + many, column),
            b'C' => self.move_to(row, column + many),
            b'D' => self.move_to(row, column.saturating_sub(many)),
            b'G' => self.move_to(row, place(0)),
            b'd' => self.move_to(place(0), column),
            b's' if inside.is_empty() => self.saved = self.cursor(),
            b'u' if inside.is_empty() => self.put_back(self.saved.clone()),
            b'X' => self.erase(row, column, column + many),
            b'K' => match number(0).unwrap_or(0) {
                0 => self.erase(row, column, self.columns),
                1 => self.erase(row, 0, column + 1),
                2 => self.erase(row, 0, self.columns),
                _ => return false,
            },
            b'J' => {
                let (rows, here) = match number(0).unwrap_or(0) {
                    0 => (row + 1..self.rows, column..self.columns),
                    1 => (0..row, 0..column + 1),
                    2 => (0..self.rows, 0..0),
                    _ => return false,
                };
                self.erase(row, here.start, here.end);
                for row in rows {
                    self.erase(row, 0, self.columns);
                }
            }
            _ => return false,
        }
        true
    }

    fn erase(&mut self, row: usize, from: usize, to: usize) {
        let to = to.min(self.columns);
        if from >= to {
            return;
        }
        self.part_a_wide_character(row, from);
        self.part_a_wide_character(row, to);
        self.cells[row][from..to].fill(Cell::erased(&self.look));
    }

    fn mode(&mut self, mode: &str, on: bool) -> bool {
        match (mode, on) {
            ("25", _) => self.cursor_shown = on,
            ("2026", true) => self.held = Some(self.seen()),
            ("2026", false) => self.held = None,
            ("1049", true) if self.beneath.is_none() => {
                let fresh = blank(self.rows, self.columns);
                self.beneath = Some(Beneath {
                    cells: std::mem::replace(&mut self.cells, fresh),
                    saved: self.cursor(),
                });
                self.saved = AT_THE_START;
            }
            ("1049", false) => {
                if let Some(beneath) = self.beneath.take() {
                    self.cells = beneath.cells;
                    self.saved = beneath.saved;
                    self.put_back(self.saved.clone());
                }
            }
            ("1049", true) => {}
            _ => return MODES_THAT_DRAW_NOTHING.contains(&mode),
        }
        true
    }

    fn look_like(&mut self, inside: &str) -> bool {
        let Some(settings) = each_setting(inside) else {
            return false;
        };
        let mut settings = settings.into_iter();
        while let Some(setting) = settings.next() {
            match setting {
                0 => {
                    self.look = Look {
                        link: self.look.link.take(),
                        ..PLAIN
                    }
                }
                1 => self.look.attributes |= Modifier::BOLD,
                2 => self.look.attributes |= Modifier::DIM,
                3 => self.look.attributes |= Modifier::ITALIC,
                4 => self.look.attributes |= Modifier::UNDERLINED,
                5 => self.look.attributes |= Modifier::SLOW_BLINK,
                6 => self.look.attributes |= Modifier::RAPID_BLINK,
                7 => self.look.attributes |= Modifier::REVERSED,
                8 => self.look.attributes |= Modifier::HIDDEN,
                9 => self.look.attributes |= Modifier::CROSSED_OUT,
                22 => self.look.attributes -= Modifier::BOLD | Modifier::DIM,
                23 => self.look.attributes -= Modifier::ITALIC,
                24 => self.look.attributes -= Modifier::UNDERLINED,
                25 => self.look.attributes -= Modifier::SLOW_BLINK | Modifier::RAPID_BLINK,
                27 => self.look.attributes -= Modifier::REVERSED,
                28 => self.look.attributes -= Modifier::HIDDEN,
                29 => self.look.attributes -= Modifier::CROSSED_OUT,
                30..=37 => self.look.text = Color::Indexed(setting as u8 - 30),
                40..=47 => self.look.background = Color::Indexed(setting as u8 - 40),
                90..=97 => self.look.text = Color::Indexed(setting as u8 - 90 + 8),
                100..=107 => self.look.background = Color::Indexed(setting as u8 - 100 + 8),
                39 => self.look.text = Color::Reset,
                49 => self.look.background = Color::Reset,
                59 => self.look.underline = Color::Reset,
                38 | 48 | 58 => {
                    let Some(colour) = a_colour(&mut settings) else {
                        return false;
                    };
                    match setting {
                        38 => self.look.text = colour,
                        48 => self.look.background = colour,
                        _ => self.look.underline = colour,
                    }
                }
                _ => return false,
            }
        }
        true
    }

    /// A link is the only one of these that is on the screen. The others name
    /// the window, ask after colours and fill the clipboard.
    fn operating_system_command(&mut self, inside: &[u8]) -> bool {
        let said = String::from_utf8_lossy(inside);
        let (command, rest) = said.split_once(';').unwrap_or((&said, ""));
        match command {
            "8" => {
                let to = rest.split_once(';').map_or("", |(_, to)| to);
                self.look.link = (!to.is_empty()).then(|| to.into());
                true
            }
            "0" | "1" | "2" | "52" => true,
            // Asked for, and none of them set.
            "4" => rest.split(';').skip(1).step_by(2).all(|to| to == "?"),
            "10" | "11" | "12" => rest.split(';').all(|to| to == "?"),
            _ => false,
        }
    }
}

fn blank(rows: usize, columns: usize) -> Vec<Vec<Cell>> {
    vec![vec![Cell::erased(&PLAIN); columns]; rows]
}

/// The numbers between semicolons, with nothing for one left out.
fn numbers(inside: &str) -> Option<Vec<Option<usize>>> {
    inside
        .split(';')
        .map(|number| match number {
            "" => Some(None),
            number => number.parse().ok().map(Some),
        })
        .collect()
}

/// The numbers a look is set by. A colour may be one setting whose parts are
/// parted by colons, with an empty place for a colour space. Any other setting
/// with parts, such as a style of underline, is not one this knows.
fn each_setting(inside: &str) -> Option<Vec<usize>> {
    let mut settings = Vec::new();
    for setting in inside.split(';') {
        let parts: Vec<&str> = setting.split(':').collect();
        let parts = match parts[..] {
            [_] | ["38" | "48" | "58", "5", _] | ["38" | "48" | "58", "2", _, _, _] => parts,
            [of @ ("38" | "48" | "58"), "2", "", red, green, blue] => {
                vec![of, "2", red, green, blue]
            }
            _ => return None,
        };
        for part in parts {
            settings.push(if part.is_empty() {
                0
            } else {
                part.parse().ok()?
            });
        }
    }
    Some(settings)
}

fn a_colour(settings: &mut impl Iterator<Item = usize>) -> Option<Color> {
    let kind = settings.next()?;
    let mut part = || u8::try_from(settings.next()?).ok();
    match kind {
        5 => Some(Color::Indexed(part()?)),
        2 => Some(Color::Rgb(part()?, part()?, part()?)),
        _ => None,
    }
}

/// How many bytes the sequence or character at the head of `waiting` takes,
/// or nothing while the end of it has not arrived.
fn length_of_the_first(waiting: &[u8]) -> Option<usize> {
    match waiting {
        [] | [ESC] => None,
        [ESC, b'[', inside @ ..] => inside
            .iter()
            .position(|byte| (0x40..=0x7e).contains(byte))
            .map(|end| 2 + end + 1),
        [ESC, b']' | b'_' | b'P' | b'^' | b'X', inside @ ..] => {
            let ended = |at: usize| inside[at..].starts_with(b"\x1b\\");
            (0..inside.len()).find_map(|at| match inside[at] {
                0x07 => Some(2 + at + 1),
                ESC if ended(at) => Some(2 + at + 2),
                _ => None,
            })
        }
        // One naming a character set has a byte more.
        [ESC, b'(' | b')' | b'*' | b'+' | b'#' | b' ', ..] => (waiting.len() > 2).then_some(3),
        [ESC, ..] => Some(2),
        [first, ..] => {
            let length = match first {
                0xc0..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf7 => 4,
                _ => 1,
            };
            (waiting.len() >= length).then_some(length)
        }
    }
}

fn without_its_end(inside: &[u8]) -> &[u8] {
    inside
        .strip_suffix(b"\x1b\\")
        .or_else(|| inside.strip_suffix(b"\x07"))
        .unwrap_or(inside)
}
