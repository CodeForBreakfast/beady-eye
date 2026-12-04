//! The pictures the bead window draws: which it has asked for, which the
//! terminal holds, and which it has yet to be sent.
//!
//! Nothing is fetched until the terminal has said it draws pictures and the
//! reader has opened the window on a bead whose surface names one. A picture
//! that comes back is sent to the terminal before the next frame, and drawn
//! in that frame. One that does not leaves its Image drawing its link.

use std::collections::BTreeSet;

use crate::collect::picture::{Fetched, Fetches, Png};
use crate::view::a2ui::picture::{self, Cell, Picture, Pictures};

/// The first id a picture is sent under. Ids are the terminal's to share
/// among every program drawing in it, so `bdi`'s start well away from the
/// small numbers another program counts up from.
const FIRST_ID: u32 = 0xBD_0001;

/// The most pictures one run sends, which keeps every id inside the colour
/// a placeholder cell carries it in.
const MOST_PICTURES: u32 = 0xFF_FFFF - FIRST_ID;

pub(super) struct Pictured {
    /// Whether the terminal has said it draws pictures.
    draws: bool,
    /// Where a picture is asked for.
    fetches: Box<dyn Fetches>,
    /// Each URL asked for, fetched or not.
    asked: BTreeSet<String>,
    /// The pictures the terminal holds, or will once `unsent` is sent.
    held: Pictures,
    /// Each picture fetched and not yet sent, with the id it is sent under.
    unsent: Vec<(u32, Png)>,
}

impl Pictured {
    pub(super) fn new(fetches: Box<dyn Fetches>) -> Self {
        Pictured {
            draws: false,
            fetches,
            asked: BTreeSet::new(),
            held: Pictures::NONE.clone(),
            unsent: Vec::new(),
        }
    }

    /// Take the terminal's answer to whether it draws pictures, reporting
    /// whether the screen has changed: once it does, a window up asks for
    /// its pictures.
    pub(super) fn draws(&mut self, draws: bool) -> bool {
        self.draws = draws;
        draws
    }

    /// The pictures the window draws.
    pub(super) fn held(&self) -> &Pictures {
        &self.held
    }

    /// Ask for each of `urls` not asked for before, where the terminal draws
    /// pictures.
    pub(super) fn want(&mut self, urls: Vec<String>) {
        if !self.draws {
            return;
        }
        for url in urls {
            if self.asked.insert(url.clone()) {
                self.fetches.fetch(&url);
            }
        }
    }

    /// Take what came of fetching a picture, reporting whether the screen
    /// has changed.
    pub(super) fn fetched(&mut self, fetched: Fetched) -> bool {
        let Some(png) = fetched.png else {
            return false;
        };
        let Some(id) = u32::try_from(self.held.held.len())
            .ok()
            .filter(|count| *count < MOST_PICTURES)
            .map(|count| FIRST_ID + count)
        else {
            return false;
        };
        self.held.held.insert(
            fetched.url,
            Picture {
                id,
                width: png.width,
                height: png.height,
            },
        );
        self.unsent.push((id, png));
        true
    }

    /// Take the size of the terminal's cells, where it says.
    pub(super) fn measured(&mut self, cell: Option<Cell>) {
        self.held.cell = cell.unwrap_or(Cell::UNSAID);
    }

    /// What sends the terminal each picture it has not been sent.
    pub(super) fn sending(&mut self) -> String {
        self.unsent
            .drain(..)
            .map(|(id, png)| picture::transmitted(id, &png.bytes))
            .collect()
    }
}

#[cfg(test)]
pub(super) mod testing {
    use crate::collect::picture::Fetches;

    /// Asks for nothing anywhere: what a screen in a test fetches with.
    pub(crate) struct Unfetched;

    impl Fetches for Unfetched {
        fn fetch(&self, _url: &str) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::picture::testing::png_of;
    use std::cell::RefCell;
    use std::rc::Rc;

    const CHART: &str = "https://charts.example.org/north-berth.png";

    /// Records what it is asked to fetch.
    struct Asked(Rc<RefCell<Vec<String>>>);

    impl Fetches for Asked {
        fn fetch(&self, url: &str) {
            self.0.borrow_mut().push(url.to_string());
        }
    }

    fn asking() -> (Pictured, Rc<RefCell<Vec<String>>>) {
        let asked = Rc::new(RefCell::new(Vec::new()));
        (Pictured::new(Box::new(Asked(asked.clone()))), asked)
    }

    #[test]
    fn nothing_is_fetched_before_the_terminal_says_it_draws_pictures() {
        let (mut pictured, asked) = asking();
        pictured.want(vec![CHART.to_string()]);
        assert!(asked.borrow().is_empty());
        assert!(pictured.draws(true));
        pictured.want(vec![CHART.to_string()]);
        assert_eq!(*asked.borrow(), [CHART]);
    }

    #[test]
    fn a_picture_is_asked_for_once() {
        let (mut pictured, asked) = asking();
        pictured.draws(true);
        pictured.want(vec![CHART.to_string()]);
        pictured.want(vec![CHART.to_string()]);
        assert_eq!(*asked.borrow(), [CHART]);
    }

    #[test]
    fn a_fetched_picture_is_held_and_sent_once() {
        let (mut pictured, _) = asking();
        let png = png_of(640, 320);
        assert!(pictured.fetched(Fetched {
            url: CHART.to_string(),
            png: Some(Png {
                bytes: png.clone(),
                width: 640,
                height: 320
            }),
        }));
        let held = pictured.held().held[CHART];
        assert_eq!((held.width, held.height), (640, 320));
        assert_eq!(pictured.sending(), picture::transmitted(held.id, &png));
        assert_eq!(pictured.sending(), "");
    }

    #[test]
    fn a_fetch_that_came_to_nothing_holds_nothing_and_changes_nothing() {
        let (mut pictured, _) = asking();
        assert!(!pictured.fetched(Fetched {
            url: CHART.to_string(),
            png: None,
        }));
        assert!(pictured.held().held.is_empty());
        assert_eq!(pictured.sending(), "");
    }
}
