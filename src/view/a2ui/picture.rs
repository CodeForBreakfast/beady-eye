//! An A2UI Image's picture, drawn in the terminal by kitty's graphics
//! protocol.
//!
//! The picture is sent to the terminal once, under an id of its own, and
//! placed as a virtual placement some columns wide and some rows tall. The
//! window then draws it the way it draws text: as rows of placeholder cells,
//! each a character the protocol reserves, with diacritics saying which row
//! and column of the picture the cell shows, in a colour that carries the
//! picture's id. A cell scrolls, is covered and is redrawn as any other
//! cell is, and a terminal that knows nothing of pictures is never sent
//! one.

use std::collections::BTreeMap;

use base64::Engine;

/// A picture the terminal holds: the id it was sent under, and its size in
/// pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Picture {
    pub(crate) id: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

/// The pictures the terminal holds, by the URL each was fetched from, and
/// the size in pixels of one of its cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pictures {
    pub(crate) held: BTreeMap<String, Picture>,
    pub(crate) cell: Cell,
}

/// The size in pixels of one of the terminal's cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Cell {
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl Cell {
    /// The cell of a terminal that does not say how many pixels its cells
    /// are: twice as tall as it is wide, as most fonts draw.
    pub(crate) const UNSAID: Cell = Cell {
        width: 8,
        height: 16,
    };
}

impl Pictures {
    /// No pictures, which draws every Image as its link.
    pub(crate) const NONE: &'static Pictures = &Pictures {
        held: BTreeMap::new(),
        cell: Cell::UNSAID,
    };
}

/// The character every cell of a placed picture draws.
const PLACEHOLDER: char = '\u{10EEEE}';

/// The diacritics that say which row and which column of a picture a
/// placeholder cell shows, the first for the first, as kitty lists them.
const DIACRITICS: [char; 297] = [
    '\u{0305}',
    '\u{030D}',
    '\u{030E}',
    '\u{0310}',
    '\u{0312}',
    '\u{033D}',
    '\u{033E}',
    '\u{033F}',
    '\u{0346}',
    '\u{034A}',
    '\u{034B}',
    '\u{034C}',
    '\u{0350}',
    '\u{0351}',
    '\u{0352}',
    '\u{0357}',
    '\u{035B}',
    '\u{0363}',
    '\u{0364}',
    '\u{0365}',
    '\u{0366}',
    '\u{0367}',
    '\u{0368}',
    '\u{0369}',
    '\u{036A}',
    '\u{036B}',
    '\u{036C}',
    '\u{036D}',
    '\u{036E}',
    '\u{036F}',
    '\u{0483}',
    '\u{0484}',
    '\u{0485}',
    '\u{0486}',
    '\u{0487}',
    '\u{0592}',
    '\u{0593}',
    '\u{0594}',
    '\u{0595}',
    '\u{0597}',
    '\u{0598}',
    '\u{0599}',
    '\u{059C}',
    '\u{059D}',
    '\u{059E}',
    '\u{059F}',
    '\u{05A0}',
    '\u{05A1}',
    '\u{05A8}',
    '\u{05A9}',
    '\u{05AB}',
    '\u{05AC}',
    '\u{05AF}',
    '\u{05C4}',
    '\u{0610}',
    '\u{0611}',
    '\u{0612}',
    '\u{0613}',
    '\u{0614}',
    '\u{0615}',
    '\u{0616}',
    '\u{0617}',
    '\u{0657}',
    '\u{0658}',
    '\u{0659}',
    '\u{065A}',
    '\u{065B}',
    '\u{065D}',
    '\u{065E}',
    '\u{06D6}',
    '\u{06D7}',
    '\u{06D8}',
    '\u{06D9}',
    '\u{06DA}',
    '\u{06DB}',
    '\u{06DC}',
    '\u{06DF}',
    '\u{06E0}',
    '\u{06E1}',
    '\u{06E2}',
    '\u{06E4}',
    '\u{06E7}',
    '\u{06E8}',
    '\u{06EB}',
    '\u{06EC}',
    '\u{0730}',
    '\u{0732}',
    '\u{0733}',
    '\u{0735}',
    '\u{0736}',
    '\u{073A}',
    '\u{073D}',
    '\u{073F}',
    '\u{0740}',
    '\u{0741}',
    '\u{0743}',
    '\u{0745}',
    '\u{0747}',
    '\u{0749}',
    '\u{074A}',
    '\u{07EB}',
    '\u{07EC}',
    '\u{07ED}',
    '\u{07EE}',
    '\u{07EF}',
    '\u{07F0}',
    '\u{07F1}',
    '\u{07F3}',
    '\u{0816}',
    '\u{0817}',
    '\u{0818}',
    '\u{0819}',
    '\u{081B}',
    '\u{081C}',
    '\u{081D}',
    '\u{081E}',
    '\u{081F}',
    '\u{0820}',
    '\u{0821}',
    '\u{0822}',
    '\u{0823}',
    '\u{0825}',
    '\u{0826}',
    '\u{0827}',
    '\u{0829}',
    '\u{082A}',
    '\u{082B}',
    '\u{082C}',
    '\u{082D}',
    '\u{0951}',
    '\u{0953}',
    '\u{0954}',
    '\u{0F82}',
    '\u{0F83}',
    '\u{0F86}',
    '\u{0F87}',
    '\u{135D}',
    '\u{135E}',
    '\u{135F}',
    '\u{17DD}',
    '\u{193A}',
    '\u{1A17}',
    '\u{1A75}',
    '\u{1A76}',
    '\u{1A77}',
    '\u{1A78}',
    '\u{1A79}',
    '\u{1A7A}',
    '\u{1A7B}',
    '\u{1A7C}',
    '\u{1B6B}',
    '\u{1B6D}',
    '\u{1B6E}',
    '\u{1B6F}',
    '\u{1B70}',
    '\u{1B71}',
    '\u{1B72}',
    '\u{1B73}',
    '\u{1CD0}',
    '\u{1CD1}',
    '\u{1CD2}',
    '\u{1CDA}',
    '\u{1CDB}',
    '\u{1CE0}',
    '\u{1DC0}',
    '\u{1DC1}',
    '\u{1DC3}',
    '\u{1DC4}',
    '\u{1DC5}',
    '\u{1DC6}',
    '\u{1DC7}',
    '\u{1DC8}',
    '\u{1DC9}',
    '\u{1DCB}',
    '\u{1DCC}',
    '\u{1DD1}',
    '\u{1DD2}',
    '\u{1DD3}',
    '\u{1DD4}',
    '\u{1DD5}',
    '\u{1DD6}',
    '\u{1DD7}',
    '\u{1DD8}',
    '\u{1DD9}',
    '\u{1DDA}',
    '\u{1DDB}',
    '\u{1DDC}',
    '\u{1DDD}',
    '\u{1DDE}',
    '\u{1DDF}',
    '\u{1DE0}',
    '\u{1DE1}',
    '\u{1DE2}',
    '\u{1DE3}',
    '\u{1DE4}',
    '\u{1DE5}',
    '\u{1DE6}',
    '\u{1DFE}',
    '\u{20D0}',
    '\u{20D1}',
    '\u{20D4}',
    '\u{20D5}',
    '\u{20D6}',
    '\u{20D7}',
    '\u{20DB}',
    '\u{20DC}',
    '\u{20E1}',
    '\u{20E7}',
    '\u{20E9}',
    '\u{20F0}',
    '\u{2CEF}',
    '\u{2CF0}',
    '\u{2CF1}',
    '\u{2DE0}',
    '\u{2DE1}',
    '\u{2DE2}',
    '\u{2DE3}',
    '\u{2DE4}',
    '\u{2DE5}',
    '\u{2DE6}',
    '\u{2DE7}',
    '\u{2DE8}',
    '\u{2DE9}',
    '\u{2DEA}',
    '\u{2DEB}',
    '\u{2DEC}',
    '\u{2DED}',
    '\u{2DEE}',
    '\u{2DEF}',
    '\u{2DF0}',
    '\u{2DF1}',
    '\u{2DF2}',
    '\u{2DF3}',
    '\u{2DF4}',
    '\u{2DF5}',
    '\u{2DF6}',
    '\u{2DF7}',
    '\u{2DF8}',
    '\u{2DF9}',
    '\u{2DFA}',
    '\u{2DFB}',
    '\u{2DFC}',
    '\u{2DFD}',
    '\u{2DFE}',
    '\u{2DFF}',
    '\u{A66F}',
    '\u{A67C}',
    '\u{A67D}',
    '\u{A6F0}',
    '\u{A6F1}',
    '\u{A8E0}',
    '\u{A8E1}',
    '\u{A8E2}',
    '\u{A8E3}',
    '\u{A8E4}',
    '\u{A8E5}',
    '\u{A8E6}',
    '\u{A8E7}',
    '\u{A8E8}',
    '\u{A8E9}',
    '\u{A8EA}',
    '\u{A8EB}',
    '\u{A8EC}',
    '\u{A8ED}',
    '\u{A8EE}',
    '\u{A8EF}',
    '\u{A8F0}',
    '\u{A8F1}',
    '\u{AAB0}',
    '\u{AAB2}',
    '\u{AAB3}',
    '\u{AAB7}',
    '\u{AAB8}',
    '\u{AABE}',
    '\u{AABF}',
    '\u{AAC1}',
    '\u{FE20}',
    '\u{FE21}',
    '\u{FE22}',
    '\u{FE23}',
    '\u{FE24}',
    '\u{FE25}',
    '\u{FE26}',
    '\u{10A0F}',
    '\u{10A38}',
    '\u{1D185}',
    '\u{1D186}',
    '\u{1D187}',
    '\u{1D188}',
    '\u{1D189}',
    '\u{1D1AA}',
    '\u{1D1AB}',
    '\u{1D1AC}',
    '\u{1D1AD}',
    '\u{1D242}',
    '\u{1D243}',
    '\u{1D244}',
];

/// The most rows and the most columns a picture is drawn in, which is as
/// many as there are diacritics to number them.
pub(crate) const MOST_CELLS: usize = DIACRITICS.len();

/// The columns and the rows `picture` is drawn in, no wider than `width`
/// columns: as many columns as its pixels fill where they fit, and as many
/// rows as keep its shape.
pub(crate) fn sized(picture: Picture, width: usize, cell: Cell) -> (usize, usize) {
    let own = (picture.width as usize).div_ceil(cell.width.max(1) as usize);
    let columns = own.min(width).clamp(1, MOST_CELLS);
    let tall = picture.height as u64 * columns as u64 * u64::from(cell.width.max(1));
    let across = picture.width as u64 * u64::from(cell.height.max(1));
    let rows = usize::try_from(tall.div_ceil(across.max(1))).unwrap_or(MOST_CELLS);
    (columns, rows.clamp(1, MOST_CELLS))
}

/// The rows of placeholder cells that draw a picture `columns` wide and
/// `rows` tall.
pub(crate) fn placeholders(columns: usize, rows: usize) -> Vec<String> {
    (0..rows.min(MOST_CELLS))
        .map(|row| {
            (0..columns.min(MOST_CELLS))
                .flat_map(|column| [PLACEHOLDER, DIACRITICS[row], DIACRITICS[column]])
                .collect()
        })
        .collect()
}

/// Whether `text` is placeholder cells, which draw a picture.
pub(crate) fn draws(text: &str) -> bool {
    text.starts_with(PLACEHOLDER)
}

/// The id of the placement that draws a picture `columns` wide and `rows`
/// tall. One picture drawn at two sizes is two placements, and a placeholder
/// cell names which it draws a piece of, so each id is its size's own.
pub(crate) fn placement(columns: usize, rows: usize) -> u32 {
    const APART: usize = MOST_CELLS + 1;
    let (columns, rows) = (columns.min(MOST_CELLS), rows.clamp(1, MOST_CELLS));
    u32::try_from(columns * APART + rows).unwrap_or(1)
}

/// What places the picture `id` as the virtual placement its placeholder
/// cells draw, `columns` wide and `rows` tall, replacing any it had at that
/// size.
pub(crate) fn placed(id: u32, columns: usize, rows: usize) -> String {
    let placement = placement(columns, rows);
    format!("\x1b_Ga=p,U=1,i={id},p={placement},c={columns},r={rows},q=2\x1b\\")
}

/// The most of a picture's encoding one escape carries, as the protocol
/// asks.
const CHUNK: usize = 4096;

/// What sends the PNG `png` to the terminal under the id `id`, to be placed
/// later, in as many escapes as its encoding takes. The terminal answers
/// whether it holds the picture once it has decoded it.
pub(crate) fn transmitted(id: u32, png: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(png);
    let chunks: Vec<&[u8]> = encoded.as_bytes().chunks(CHUNK).collect();
    let mut said = String::new();
    for (at, chunk) in chunks.iter().enumerate() {
        let more = u8::from(at + 1 < chunks.len());
        let chunk = std::str::from_utf8(chunk).unwrap_or_default();
        if at == 0 {
            said.push_str(&format!("\x1b_Ga=t,f=100,i={id},m={more};{chunk}\x1b\\"));
        } else {
            said.push_str(&format!("\x1b_Gm={more};{chunk}\x1b\\"));
        }
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::palette;
    use ratatui::style::Color;
    use ratatui::text::Span;

    const CHART: Picture = Picture {
        id: 0x00_BD_01,
        width: 640,
        height: 320,
    };

    #[test]
    fn a_picture_is_as_many_columns_as_its_pixels_fill_and_keeps_its_shape() {
        assert_eq!(sized(CHART, 200, Cell::UNSAID), (80, 20));
    }

    #[test]
    fn a_picture_wider_than_the_room_is_drawn_as_wide_as_the_room() {
        assert_eq!(sized(CHART, 40, Cell::UNSAID), (40, 10));
    }

    #[test]
    fn a_picture_is_never_more_cells_than_there_are_diacritics_to_number_them() {
        let tall = Picture {
            height: 100_000,
            ..CHART
        };
        assert_eq!(sized(tall, 40, Cell::UNSAID), (40, MOST_CELLS));
    }

    #[test]
    fn a_placeholder_row_is_a_column_to_a_cell() {
        let rows = placeholders(3, 2);
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter().all(|row| Span::raw(row.as_str()).width() == 3),
            "{rows:?}"
        );
        assert_eq!(
            rows[1].chars().take(6).collect::<String>(),
            "\u{10EEEE}\u{030D}\u{0305}\u{10EEEE}\u{030D}\u{030D}"
        );
    }

    #[test]
    fn a_placeholders_colours_are_its_pictures_id_and_its_placements() {
        let style = palette::picture(CHART.id, 0x01_02_03);
        assert_eq!(style.fg, Some(Color::Rgb(0x00, 0xBD, 0x01)));
        assert_eq!(style.underline_color, Some(Color::Rgb(0x01, 0x02, 0x03)));
    }

    /// One picture drawn at two sizes is two placements, and the
    /// placeholder cells of each name their own.
    #[test]
    fn a_picture_drawn_at_two_sizes_is_two_placements() {
        let (wide, narrow) = (
            sized(CHART, 80, Cell::UNSAID),
            sized(CHART, 40, Cell::UNSAID),
        );
        assert_ne!(placement(wide.0, wide.1), placement(narrow.0, narrow.1));
        assert_ne!(
            placed(CHART.id, wide.0, wide.1),
            placed(CHART.id, narrow.0, narrow.1)
        );
        assert!(placed(CHART.id, 40, 10).contains(&format!("p={},", placement(40, 10))));
    }

    #[test]
    fn every_size_a_picture_is_drawn_at_has_a_placement_of_its_own() {
        let mut seen = std::collections::BTreeSet::new();
        for columns in 1..=MOST_CELLS {
            for rows in 1..=MOST_CELLS {
                let placement = placement(columns, rows);
                assert!(placement > 0 && placement < 1 << 24, "{columns}x{rows}");
                assert!(seen.insert(placement), "{columns}x{rows}");
            }
        }
    }

    /// A picture is sent in chunks, the last of which says it is the last,
    /// and the terminal is left to answer whether it holds the picture.
    #[test]
    fn a_picture_is_sent_in_chunks_the_last_of_which_says_it_is_the_last() {
        let said = transmitted(7, &vec![0; 6000]);
        let escapes: Vec<&str> = said.split("\x1b\\").filter(|e| !e.is_empty()).collect();
        assert_eq!(escapes.len(), 2, "{escapes:?}");
        assert!(escapes[0].starts_with("\x1b_Ga=t,f=100,i=7,m=1;"));
        assert!(escapes[1].starts_with("\x1b_Gm=0;"));
    }
}
