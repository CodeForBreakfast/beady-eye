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

/// The same, for a pane that was drawing as fast as it could be read where
/// none of it showed on the band. Watching such a pane saves no read and
/// costs the provider every frame, so it is tried again only now and then.
const STILL_AFTER_DRAWING_UNSEEN: u8 = 40;

/// How long a pane being waited on goes unread however quiet it is, for a
/// provider that has stopped saying what it draws without ending the watch.
const READ_AT_LEAST_EVERY: Duration = Duration::from_secs(10);

/// What the band knows of whether its pane is drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stillness {
    Polled {
        /// How many reads in a row have found nothing new.
        found_nothing: u8,
        /// How many have to before the pane is waited on.
        still_after: u8,
    },
    WaitedOn {
        /// Whether the pane has drawn since the read last asked for was.
        drew: bool,
        /// Whether it drew before it would have been polled.
        hurried: bool,
        /// How many reads in a row such a draw has asked for and found
        /// nothing new.
        unseen: u8,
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
    pub(super) const MOVING: Self = Stillness::Polled {
        found_nothing: 0,
        still_after: STILL_AFTER,
    };

    const WAITED_ON: Self = Stillness::WaitedOn {
        drew: false,
        hurried: false,
        unseen: 0,
    };

    /// Take an answer that found the pane `changed` or not, and say what it
    /// calls for and how long until the next read, where one is made every
    /// `every` while the pane is polled.
    pub(super) fn read(&mut self, changed: bool, every: Duration) -> (Watching, Duration) {
        let rest = every.max(READ_AT_LEAST_EVERY);
        let (next, watching, after) = match *self {
            Stillness::Unsaid => (Stillness::Unsaid, Watching::AsItIs, every),
            Stillness::WaitedOn { .. } if changed => (Self::MOVING, Watching::Ends, every),
            Stillness::WaitedOn {
                hurried: true,
                unseen,
                ..
            } if unseen + 1 >= STILL_AFTER => (
                Stillness::Polled {
                    found_nothing: 0,
                    still_after: STILL_AFTER_DRAWING_UNSEEN,
                },
                Watching::Ends,
                every,
            ),
            Stillness::WaitedOn {
                drew,
                hurried,
                unseen,
            } => (
                Stillness::WaitedOn {
                    drew: false,
                    hurried: false,
                    unseen: if hurried { unseen + 1 } else { 0 },
                },
                Watching::AsItIs,
                if drew { every } else { rest },
            ),
            Stillness::Polled { .. } if changed => (Self::MOVING, Watching::AsItIs, every),
            Stillness::Polled {
                found_nothing,
                still_after,
            } if found_nothing + 1 >= still_after => (Self::WAITED_ON, Watching::Begins, rest),
            Stillness::Polled {
                found_nothing,
                still_after,
            } => (
                Stillness::Polled {
                    found_nothing: found_nothing + 1,
                    still_after,
                },
                Watching::AsItIs,
                every,
            ),
        };
        *self = next;
        (watching, after)
    }

    /// Take word that the pane drew, while a read of it is `out` or not, and
    /// `within` the interval of the last answer or not. Says whether the pane
    /// is to be read again as soon as its interval allows.
    ///
    /// A read that is out may have been made before what was drawn, so its
    /// answer is followed by another.
    pub(super) fn drew(&mut self, out: bool, within: bool) -> bool {
        match self {
            Stillness::WaitedOn { drew, hurried, .. } => {
                *drew = out;
                *hurried |= out || within;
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

        assert!(pane.drew(false, false));
        assert_eq!(pane.read(true, EVERY), (Watching::Ends, EVERY));
        assert_eq!(pane, Stillness::MOVING);
    }

    /// Moving a cursor draws and leaves nothing new to read.
    #[test]
    fn a_pane_that_drew_nothing_new_goes_on_being_waited_on() {
        let mut pane = still();

        assert!(pane.drew(false, false));
        assert_eq!(
            pane.read(false, EVERY),
            (Watching::AsItIs, READ_AT_LEAST_EVERY)
        );
        assert!(pane.is_waited_on());
    }

    #[test]
    fn a_pane_that_drew_while_a_read_was_out_is_read_once_more() {
        let mut pane = still();

        assert!(!pane.drew(true, true), "the read that is out comes first");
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
        assert!(!pane.drew(false, false));
    }

    /// Such as one with a clock on a row the band has no room for.
    #[test]
    fn a_pane_drawing_fast_where_none_of_it_is_seen_is_polled_for_a_good_while() {
        let mut pane = still();

        let mut ended_after = 0;
        while pane.is_waited_on() {
            ended_after += 1;
            assert!(pane.drew(false, true));
            pane.read(false, EVERY);
        }
        assert_eq!(ended_after, STILL_AFTER);

        for _ in 1..STILL_AFTER_DRAWING_UNSEEN {
            assert_eq!(pane.read(false, EVERY), (Watching::AsItIs, EVERY));
        }
        assert_eq!(
            pane.read(false, EVERY),
            (Watching::Begins, READ_AT_LEAST_EVERY)
        );
    }

    /// Polling it would read it oftener than it draws.
    #[test]
    fn a_pane_drawing_slowly_where_none_of_it_is_seen_goes_on_being_waited_on() {
        let mut pane = still();

        for _ in 0..STILL_AFTER * 3 {
            assert!(pane.drew(false, false));
            pane.read(false, EVERY);
        }

        assert!(pane.is_waited_on());
    }

    /// The reader's own interval is never shortened by a pane being still.
    #[test]
    fn an_interval_longer_than_the_wait_is_kept() {
        let every = READ_AT_LEAST_EVERY * 2;
        let mut pane = still();

        assert_eq!(pane.read(false, every), (Watching::AsItIs, every));
    }
}
