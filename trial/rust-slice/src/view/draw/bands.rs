//! The bands the screen is divided into.

use ratatui::layout::Rect;

/// The two bands of the screen, top to bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Regions {
    pub forest: Rect,
    pub keys: Rect,
}

/// Divide the screen between the forest and the key bar.
pub fn regions(area: Rect) -> Regions {
    let keys = key_rows(area);
    let forest = area.height - keys;

    Regions {
        forest: Rect {
            height: forest,
            ..area
        },
        keys: Rect {
            y: area.y + forest,
            height: keys,
            ..area
        },
    }
}

/// How many rows the key bar takes at the foot of the screen: one, unless
/// the screen is a single row and the forest needs it.
fn key_rows(area: Rect) -> u16 {
    if area.height >= 2 {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_full_screen_gives_the_forest_every_row_above_the_keys() {
        let bands = regions(Rect::new(0, 0, 80, 24));

        assert_eq!(bands.forest, Rect::new(0, 0, 80, 23));
        assert_eq!(bands.keys, Rect::new(0, 23, 80, 1));
    }

    /// The two smallest screens that still show something, pinned so the rule
    /// that produces them cannot be simplified into one that does not.
    #[test]
    fn the_smallest_screens_spend_their_rows_on_the_forest_first() {
        assert_eq!(
            regions(Rect::new(0, 0, 80, 2)),
            Regions {
                forest: Rect::new(0, 0, 80, 1),
                keys: Rect::new(0, 1, 80, 1),
            }
        );
        assert_eq!(
            regions(Rect::new(0, 0, 80, 1)),
            Regions {
                forest: Rect::new(0, 0, 80, 1),
                keys: Rect::new(0, 1, 80, 0),
            }
        );
    }

    /// The two bands are the screen: a gap between them would draw whatever
    /// the last frame left there, and an overlap would draw two things at once.
    #[test]
    fn the_two_bands_tile_the_screen_exactly() {
        for height in 0..40 {
            let area = Rect::new(3, 7, 80, height);
            let bands = regions(area);

            assert_eq!(bands.forest.y, area.y, "{height} rows");
            assert_eq!(
                bands.keys.y,
                bands.forest.y + bands.forest.height,
                "{height} rows"
            );
            assert_eq!(
                bands.forest.height + bands.keys.height,
                area.height,
                "{height} rows"
            );
        }
    }
}
