//! The pictures the bead window draws: which it has asked for, which the
//! terminal holds, and which it has yet to be sent.
//!
//! Nothing is fetched until the terminal has said it draws pictures and the
//! reader has opened the window on a bead whose surface names one. A picture
//! that comes back is sent to the terminal before the next frame, and drawn
//! in that frame. One that does not leaves its Image drawing its link.

use std::collections::{BTreeSet, VecDeque};

use crate::collect::picture::{Fetched, Fetches, Png};
use crate::view::a2ui::picture::{self, Cell, Picture, Pictures};

/// The first id a picture is sent under. Ids are the terminal's to share
/// among every program drawing in it, so `bdi`'s start well away from the
/// small numbers another program counts up from.
const FIRST_ID: u32 = 0xBD_0001;

/// The most pictures one run asks for, however many its surfaces name.
const MOST_ASKED: usize = 256;

/// The most pictures being fetched at once. The rest wait their turn.
const MOST_AT_ONCE: usize = 4;

/// The most memory, in bytes, the pictures `bdi` sends may take in the
/// terminal once it has decoded them. kitty and Ghostty each keep 320 MiB
/// of pictures for a screen and drop the oldest past it, and every program
/// drawing in the terminal shares that, so `bdi` keeps to a share of it.
const MOST_DECODED: u64 = 256 * 1024 * 1024;

pub(super) struct Pictured {
    /// Whether the terminal has said it draws pictures.
    draws: bool,
    /// Where a picture is asked for.
    fetches: Box<dyn Fetches>,
    /// Each URL asked for, fetched or not.
    asked: BTreeSet<String>,
    /// The URLs asked for and waiting their turn to be fetched.
    queued: VecDeque<String>,
    /// How many fetches are under way.
    fetching: usize,
    /// The pictures the terminal holds, or will once `unsent` is sent.
    held: Pictures,
    /// Each picture fetched and not yet sent, with the id it is sent under.
    unsent: Vec<(u32, Png)>,
    /// The memory the pictures held take in the terminal.
    decoded: u64,
}

impl Pictured {
    pub(super) fn new(fetches: Box<dyn Fetches>) -> Self {
        Pictured {
            draws: false,
            fetches,
            asked: BTreeSet::new(),
            queued: VecDeque::new(),
            fetching: 0,
            held: Pictures::NONE.clone(),
            unsent: Vec::new(),
            decoded: 0,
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

    /// Ask for each URL `wanted` names, given the pictures held, that was
    /// not asked for before, where the terminal draws pictures and the run
    /// has not asked for as many as it may. Where the terminal does not,
    /// `wanted` is not asked.
    pub(super) fn want(&mut self, wanted: impl FnOnce(&Pictures) -> Vec<String>) {
        if !self.draws {
            return;
        }
        for url in wanted(&self.held) {
            if self.asked.len() < MOST_ASKED && self.asked.insert(url.clone()) {
                self.queued.push_back(url);
            }
        }
        self.start();
    }

    /// Start fetching what is queued, as many at once as may be.
    fn start(&mut self) {
        while self.fetching < MOST_AT_ONCE {
            let Some(url) = self.queued.pop_front() else {
                return;
            };
            self.fetching += 1;
            self.fetches.fetch(&url);
        }
    }

    /// Take what came of fetching a picture, reporting whether the screen
    /// has changed.
    pub(super) fn fetched(&mut self, fetched: Fetched) -> bool {
        self.fetching = self.fetching.saturating_sub(1);
        self.start();
        let Some(png) = fetched.png else {
            return false;
        };
        let decoded = self.decoded + u64::from(png.width) * u64::from(png.height) * 4;
        if decoded > MOST_DECODED {
            return false;
        }
        self.decoded = decoded;
        let Ok(count) = u32::try_from(self.held.held.len()) else {
            return false;
        };
        let id = FIRST_ID + count;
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
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::collect::picture::Fetches;

    /// Asks for nothing anywhere: what a screen in a test fetches with.
    pub(crate) struct Unfetched;

    impl Fetches for Unfetched {
        fn fetch(&self, _url: &str) {}
    }

    /// Records each URL it is asked to fetch, and fetches nothing.
    pub(crate) struct Asked(pub(crate) Rc<RefCell<Vec<String>>>);

    impl Fetches for Asked {
        fn fetch(&self, url: &str) {
            self.0.borrow_mut().push(url.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Asked;
    use super::*;
    use crate::collect::picture::testing::png_of;
    use std::cell::RefCell;
    use std::rc::Rc;

    const CHART: &str = "https://charts.example.org/north-berth.png";

    fn asking() -> (Pictured, Rc<RefCell<Vec<String>>>) {
        let asked = Rc::new(RefCell::new(Vec::new()));
        (Pictured::new(Box::new(Asked(asked.clone()))), asked)
    }

    #[test]
    fn nothing_is_fetched_before_the_terminal_says_it_draws_pictures() {
        let (mut pictured, asked) = asking();
        pictured.want(|_| vec![CHART.to_string()]);
        assert!(asked.borrow().is_empty());
        assert!(pictured.draws(true));
        pictured.want(|_| vec![CHART.to_string()]);
        assert_eq!(*asked.borrow(), [CHART]);
    }

    #[test]
    fn no_more_than_a_few_pictures_are_fetched_at_once() {
        let (mut pictured, asked) = asking();
        pictured.draws(true);
        let urls: Vec<String> = (0..10)
            .map(|n| format!("https://charts.example.org/berth-{n}.png"))
            .collect();
        pictured.want(|_| urls.clone());
        assert_eq!(*asked.borrow(), urls[..MOST_AT_ONCE]);
        pictured.fetched(Fetched {
            url: urls[0].clone(),
            png: None,
        });
        assert_eq!(*asked.borrow(), urls[..=MOST_AT_ONCE]);
    }

    #[test]
    fn a_run_asks_for_no_more_than_so_many_pictures() {
        let (mut pictured, asked) = asking();
        pictured.draws(true);
        let urls: Vec<String> = (0..MOST_ASKED + 10)
            .map(|n| format!("https://charts.example.org/berth-{n}.png"))
            .collect();
        pictured.want(|_| urls.clone());
        for url in &urls {
            pictured.fetched(Fetched {
                url: url.clone(),
                png: None,
            });
        }
        assert_eq!(*asked.borrow(), urls[..MOST_ASKED]);
    }

    #[test]
    fn a_picture_is_asked_for_once() {
        let (mut pictured, asked) = asking();
        pictured.draws(true);
        pictured.want(|_| vec![CHART.to_string()]);
        pictured.want(|_| vec![CHART.to_string()]);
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

    /// The terminal drops pictures it holds once they take more memory than
    /// it keeps for them. A picture that would take `bdi`'s past its share
    /// is not sent, and its Image draws its link, rather than one the
    /// terminal has dropped drawing nothing.
    #[test]
    fn a_picture_past_the_terminals_memory_for_them_is_not_sent() {
        let (mut pictured, _) = asking();
        let side = 4096;
        let fits = usize::try_from(MOST_DECODED / (u64::from(side) * u64::from(side) * 4))
            .expect("a count");
        let urls: Vec<String> = (0..=fits)
            .map(|n| format!("https://charts.example.org/berth-{n}.png"))
            .collect();
        let held: Vec<bool> = urls
            .iter()
            .map(|url| {
                pictured.fetched(Fetched {
                    url: url.clone(),
                    png: Some(Png {
                        bytes: png_of(side, side),
                        width: side,
                        height: side,
                    }),
                })
            })
            .collect();
        assert!(held[..fits].iter().all(|held| *held), "{held:?}");
        assert!(!held[fits]);
        assert_eq!(pictured.held().held.len(), fits);
        assert!(!pictured.held().held.contains_key(&urls[fits]));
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
