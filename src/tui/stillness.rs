//! Whether the pane on the band is polled, or waited on until it draws.
//!
//! A pane is polled while it is changing. Once a run of reads has found
//! nothing new on it, the provider is asked to say when it next draws, and
//! no read is made until it does. Watching a pane costs the provider
//! something for everything the pane draws, so a pane that has started
//! changing goes back to being polled.

use std::time::Duration;

/// How many reads in a row find nothing new before the pane is waited on.
/// At the interval a run starts with, that is about a second.
const STILL_AFTER: u8 = 4;

/// How long a pane being waited on goes unread however quiet it is, for a
/// provider that has stopped saying what it draws without ending the watch.
const READ_AT_LEAST_EVERY: Duration = Duration::from_secs(10);

/// What the band knows of whether its pane is drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stillness {
    Polled {
        /// How many reads in a row have found nothing new.
        found_nothing: u8,
    },
    WaitedOn {
        /// Whether the pane has drawn since the read last asked for was.
        drew: bool,
    },
    /// The provider cannot say when this pane draws, so it stays polled.
    Unsaid,
}

/// What an answer about the pane calls for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Watching {
    AsItIs,
    Begins,
    Ends,
}

impl Stillness {
    pub(super) const MOVING: Self = Stillness::Polled { found_nothing: 0 };

    /// Take an answer that found the pane `changed` or not, and say what it
    /// calls for and how long until the next read, where one is made every
    /// `every` while the pane is polled.
    pub(super) fn read(&mut self, changed: bool, every: Duration) -> (Watching, Duration) {
        let rest = every.max(READ_AT_LEAST_EVERY);
        let (next, watching, after) = match *self {
            Stillness::Unsaid => (Stillness::Unsaid, Watching::AsItIs, every),
            Stillness::WaitedOn { .. } if changed => (Self::MOVING, Watching::Ends, every),
            Stillness::WaitedOn { drew } => (
                Stillness::WaitedOn { drew: false },
                Watching::AsItIs,
                if drew { every } else { rest },
            ),
            Stillness::Polled { .. } if changed => (Self::MOVING, Watching::AsItIs, every),
            Stillness::Polled { found_nothing } if found_nothing + 1 >= STILL_AFTER => {
                (Stillness::WaitedOn { drew: false }, Watching::Begins, rest)
            }
            Stillness::Polled { found_nothing } => (
                Stillness::Polled {
                    found_nothing: found_nothing + 1,
                },
                Watching::AsItIs,
                every,
            ),
        };
        *self = next;
        (watching, after)
    }

    /// Take word that the pane drew, while a read of it is `out` or not. Says
    /// whether the pane is to be read again as soon as its interval allows.
    ///
    /// A read that is out may have been made before what was drawn, so its
    /// answer is followed by another.
    pub(super) fn drew(&mut self, out: bool) -> bool {
        match self {
            Stillness::WaitedOn { drew } => {
                *drew = out;
                !out
            }
            Stillness::Polled { .. } | Stillness::Unsaid => false,
        }
    }

    pub(super) fn is_waited_on(self) -> bool {
        matches!(self, Stillness::WaitedOn { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    const EVERY: Duration = Duration::from_millis(250);

    fn still() -> Stillness {
        let mut pane = Stillness::MOVING;
        for _ in 0..STILL_AFTER {
            pane.read(false, EVERY);
        }
        assert!(pane.is_waited_on());
        pane
    }

    #[test]
    fn a_pane_that_keeps_changing_stays_polled() {
        let mut pane = Stillness::MOVING;

        for changed in [false, false, false, true, false, false, false, true] {
            assert_eq!(pane.read(changed, EVERY), (Watching::AsItIs, EVERY));
        }
    }

    #[test]
    fn a_pane_found_still_enough_times_in_a_row_is_waited_on() {
        let mut pane = Stillness::MOVING;

        let answers: Vec<_> = (0..5).map(|_| pane.read(false, EVERY)).collect();

        assert_eq!(answers[..3], [(Watching::AsItIs, EVERY); 3]);
        assert_eq!(answers[3], (Watching::Begins, READ_AT_LEAST_EVERY));
        assert_eq!(answers[4], (Watching::AsItIs, READ_AT_LEAST_EVERY));
    }

    #[test]
    fn a_pane_that_changes_while_waited_on_is_polled_again() {
        let mut pane = still();

        assert!(pane.drew(false));
        assert_eq!(pane.read(true, EVERY), (Watching::Ends, EVERY));
        assert_eq!(pane, Stillness::MOVING);
    }

    /// Moving a cursor draws and leaves nothing new to read.
    #[test]
    fn a_pane_that_drew_nothing_new_goes_on_being_waited_on() {
        let mut pane = still();

        assert!(pane.drew(false));
        assert_eq!(
            pane.read(false, EVERY),
            (Watching::AsItIs, READ_AT_LEAST_EVERY)
        );
        assert!(pane.is_waited_on());
    }

    #[test]
    fn a_pane_that_drew_while_a_read_was_out_is_read_once_more() {
        let mut pane = still();

        assert!(!pane.drew(true), "the read that is out comes first");
        assert_eq!(pane.read(false, EVERY), (Watching::AsItIs, EVERY));
        assert_eq!(
            pane.read(false, EVERY),
            (Watching::AsItIs, READ_AT_LEAST_EVERY)
        );
    }

    #[test]
    fn a_pane_the_provider_cannot_speak_for_stays_polled() {
        let mut pane = Stillness::Unsaid;

        for _ in 0..10 {
            assert_eq!(pane.read(false, EVERY), (Watching::AsItIs, EVERY));
        }
        assert!(!pane.drew(false));
    }

    /// The reader's own interval is never shortened by a pane being still.
    #[test]
    fn an_interval_longer_than_the_wait_is_kept() {
        let every = READ_AT_LEAST_EVERY * 2;
        let mut pane = still();

        assert_eq!(pane.read(false, every), (Watching::AsItIs, every));
    }
}
