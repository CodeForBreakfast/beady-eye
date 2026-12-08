//! The writes made from the bead window that no read of their bead has
//! caught up with, and what each leaves the bead taking.
//!
//! The window draws a bead as it was last read, and a write changes the bead
//! before any read can say so. So from the press until bd answers, the bead
//! takes no further write and the window says one is under way. Once bd has
//! taken a write that changes what the bead takes, the window offers what bd
//! left the bead taking, until a read shows the bead updated since.

use chrono::{DateTime, Utc};

use crate::model::join::BeadKey;
use crate::model::snapshot::Node;
use crate::view::offered::Standing;
use crate::view::Write;

/// Where the writes made to one bead stand against the bead as last read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    /// None that the read has not caught up with.
    Nothing,
    /// A write handed to bd, which has yet to answer.
    UnderWay(Write),
    /// The last write bd took, which left the bead as the standing says.
    Taken(Write, Standing),
}

impl Unread {
    /// What `node` takes, given what no read of it has said: nothing while a
    /// write is under way, and what bd left it taking once a write is taken.
    pub fn standing(self, node: &Node) -> Option<Standing> {
        match self {
            Unread::Nothing => Some(Standing::of(node)),
            Unread::UnderWay(_) => None,
            Unread::Taken(_, standing) => Some(standing),
        }
    }

    /// Whether `node` takes `write`.
    pub fn takes(self, write: Write, node: &Node) -> bool {
        self.standing(node)
            .is_some_and(|standing| standing.takes(write))
    }

    /// Whether bd's `human` commands answer `node`.
    pub fn awaits_a_human(self, node: &Node) -> bool {
        self.standing(node).is_some_and(Standing::awaits_a_human)
    }

    /// The writes `node` takes, in the order a bead offers them.
    pub fn taken(self, node: &Node) -> Vec<Write> {
        self.standing(node)
            .map(|standing| standing.taken().collect())
            .unwrap_or_default()
    }
}

/// Every write made from the window that no read has caught up with, in the
/// order they were made, which is the order bd answers them in.
#[derive(Debug, Default)]
pub struct UnreadWrites {
    made: Vec<Made>,
}

#[derive(Debug)]
struct Made {
    bead: BeadKey,
    write: Write,
    /// When the bead was last updated, as read at the press.
    read_at: Option<DateTime<Utc>>,
    /// What bd left the bead taking, once it has taken the write.
    left: Option<Standing>,
}

impl UnreadWrites {
    /// `write` handed to bd for `node`.
    pub fn handed(&mut self, node: &Node, write: Write) {
        self.made.push(Made {
            bead: node.key(),
            write,
            read_at: node.updated_at,
            left: None,
        });
    }

    /// bd's answer to the first write to `bead` it had yet to answer, with
    /// `node` the bead as last read, where a read still holds it. A refused
    /// write changed nothing and is forgotten, and so is a taken write that
    /// changes nothing the bead takes.
    pub fn answered(&mut self, bead: &BeadKey, write: Write, refused: bool, node: Option<&Node>) {
        let Some(at) = self
            .made
            .iter()
            .position(|made| made.left.is_none() && made.bead == *bead && made.write == write)
        else {
            return;
        };
        let changed = node.and_then(|node| {
            let before = self.left_before(at).unwrap_or_else(|| Standing::of(node));
            Some(before.after(write)).filter(|after| *after != before)
        });
        match changed.filter(|_| !refused) {
            Some(left) => self.made[at].left = Some(left),
            None => {
                self.made.remove(at);
            }
        }
    }

    /// A read has landed, with `node` finding a bead in it. Each write to a
    /// bead the read has caught up with is forgotten, and the writes after
    /// it count from this read.
    pub fn read<'a>(&mut self, node: impl Fn(&BeadKey) -> Option<&'a Node>) {
        let mut beads: Vec<BeadKey> = Vec::new();
        for made in self.made.iter().filter(|made| made.left.is_some()) {
            if !beads.contains(&made.bead) {
                beads.push(made.bead.clone());
            }
        }
        for bead in beads {
            let node = node(&bead);
            let Some(to) = self.caught_up_to(&bead, node) else {
                continue;
            };
            let read_at = node.and_then(|node| node.updated_at);
            let mut at = 0;
            self.made.retain_mut(|made| {
                let after = made.bead != bead || at > to;
                if made.bead == bead && after {
                    made.read_at = read_at;
                }
                at += 1;
                after
            });
        }
    }

    /// Where the writes made to `node` stand.
    pub fn of(&self, node: &Node) -> Unread {
        let mut unread = Unread::Nothing;
        for made in self.made.iter().filter(|made| node.is(&made.bead)) {
            match made.left {
                Some(left) => unread = Unread::Taken(made.write, left),
                None => return Unread::UnderWay(made.write),
            }
        }
        unread
    }

    /// Where in `made` the last write to `bead` sits that a read finding
    /// `node` has caught up with, if any.
    ///
    /// A read that no longer holds the bead has caught up with every write
    /// bd took to it. A read showing the bead not updated since the last of
    /// those writes' press may predate them all, whatever it shows, so it
    /// has caught up with none. A read showing it updated since has caught
    /// up with the writes up to the last that left the bead as the read
    /// shows it. Where none did, something besides these writes changed the
    /// bead, and the read has caught up with all of them.
    fn caught_up_to(&self, bead: &BeadKey, node: Option<&Node>) -> Option<usize> {
        let taken: Vec<usize> = (0..self.made.len())
            .filter(|&at| self.made[at].bead == *bead && self.made[at].left.is_some())
            .collect();
        let &last = taken.last()?;
        let Some(node) = node else {
            return Some(last);
        };
        if node.updated_at == self.made[last].read_at {
            return None;
        }
        let shown = Some(Standing::of(node));
        taken
            .into_iter()
            .rev()
            .find(|&at| self.made[at].left == shown)
            .or(Some(last))
    }

    /// What bd left the bead of the write at `at` taking, after the last
    /// write to it ahead of that one that it took.
    fn left_before(&self, at: usize) -> Option<Standing> {
        let bead = &self.made[at].bead;
        self.made[..at]
            .iter()
            .rev()
            .filter(|made| made.bead == *bead)
            .find_map(|made| made.left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::bd::NEEDS_A_HUMAN;
    use crate::model::anomaly::Anomaly;
    use crate::model::types::Status;
    use crate::view::draw::tests::node;

    fn a_node(id: &str) -> Node {
        node(id, "Book the dredger", Status::Open)
    }

    fn awaiting_a_human() -> Node {
        let mut node = a_node("ark-1");
        node.labels = vec![NEEDS_A_HUMAN.to_string()];
        node.updated_at = Some("2027-03-01T09:00:00Z".parse().expect("a time"));
        node
    }

    #[test]
    fn a_bead_with_no_write_made_takes_what_its_read_says() {
        let node = awaiting_a_human();
        let unread = UnreadWrites::default();

        assert_eq!(unread.of(&node), Unread::Nothing);
        assert!(unread.of(&node).takes(Write::Respond, &node));
    }

    #[test]
    fn a_bead_takes_no_write_while_one_to_it_is_under_way() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(&node, Write::Comment);

        assert_eq!(unread.of(&node), Unread::UnderWay(Write::Comment));
        assert_eq!(unread.of(&node).taken(&node), Vec::<Write>::new());
        assert!(!unread.of(&node).awaits_a_human(&node));
    }

    #[test]
    fn a_taken_response_leaves_the_bead_closed_until_a_read_shows_it_changed() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(&node, Write::Respond);
        unread.answered(&node.key(), Write::Respond, false, Some(&node));

        assert!(matches!(unread.of(&node), Unread::Taken(Write::Respond, _)));
        assert_eq!(
            unread.of(&node).taken(&node),
            [Write::Comment, Write::Reopen, Write::Priority]
        );

        unread.read(|_| Some(&node));
        assert!(
            matches!(unread.of(&node), Unread::Taken(..)),
            "a stale read"
        );

        let mut closed = node.clone();
        closed.status = Status::Closed;
        closed.updated_at = Some("2027-03-01T09:05:00Z".parse().expect("a time"));
        unread.read(|_| Some(&closed));
        assert_eq!(unread.of(&closed), Unread::Nothing);
    }

    #[test]
    fn a_read_not_updated_since_the_press_may_predate_the_write_whatever_it_shows() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(&node, Write::Respond);
        unread.answered(&node.key(), Write::Respond, false, Some(&node));

        let mut closed = node.clone();
        closed.status = Status::Closed;
        unread.read(|_| Some(&closed));

        assert!(matches!(
            unread.of(&closed),
            Unread::Taken(Write::Respond, _)
        ));
    }

    #[test]
    fn a_taken_write_is_forgotten_once_a_read_no_longer_holds_its_bead() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(&node, Write::Dismiss);
        unread.answered(&node.key(), Write::Dismiss, false, Some(&node));

        unread.read(|_| None);

        assert_eq!(unread.of(&node), Unread::Nothing);
    }

    #[test]
    fn a_refused_write_is_forgotten() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(&node, Write::Respond);
        unread.answered(&node.key(), Write::Respond, true, Some(&node));

        assert_eq!(unread.of(&node), Unread::Nothing);
    }

    #[test]
    fn a_taken_write_that_changes_nothing_the_bead_takes_is_forgotten() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(&node, Write::Comment);
        unread.answered(&node.key(), Write::Comment, false, Some(&node));

        assert_eq!(unread.of(&node), Unread::Nothing);
    }

    #[test]
    fn a_write_still_under_way_holds_the_bead_after_one_taken_before_it() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(&node, Write::Close);
        unread.handed(&node, Write::Reopen);
        unread.answered(&node.key(), Write::Close, false, Some(&node));

        assert_eq!(unread.of(&node), Unread::UnderWay(Write::Reopen));

        unread.answered(&node.key(), Write::Reopen, false, Some(&node));
        assert!(
            unread.of(&node).awaits_a_human(&node),
            "closed, then reopened"
        );
    }

    #[test]
    fn a_read_from_before_a_close_and_a_reopen_leaves_the_bead_reopened() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(&node, Write::Close);
        unread.answered(&node.key(), Write::Close, false, Some(&node));
        unread.handed(&node, Write::Reopen);
        unread.answered(&node.key(), Write::Reopen, false, Some(&node));

        unread.read(|_| Some(&node));

        assert!(matches!(unread.of(&node), Unread::Taken(Write::Reopen, _)));
        assert!(unread.of(&node).takes(Write::Close, &node));

        let mut closed = node.clone();
        closed.status = Status::Closed;
        closed.updated_at = Some("2027-03-01T09:05:00Z".parse().expect("a time"));
        unread.read(|_| Some(&closed));
        assert!(
            unread.of(&closed).takes(Write::Close, &closed),
            "a read from between the two"
        );

        let mut reopened = closed.clone();
        reopened.status = Status::Open;
        reopened.updated_at = Some("2027-03-01T09:06:00Z".parse().expect("a time"));
        unread.read(|_| Some(&reopened));
        assert_eq!(unread.of(&reopened), Unread::Nothing);
    }

    #[test]
    fn a_read_that_shows_a_close_but_not_the_reopen_after_it_keeps_the_reopen() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(&node, Write::Close);
        unread.answered(&node.key(), Write::Close, false, Some(&node));
        unread.handed(&node, Write::Reopen);
        unread.answered(&node.key(), Write::Reopen, false, Some(&node));

        let mut closed = node.clone();
        closed.status = Status::Closed;
        closed.updated_at = Some("2027-03-01T09:05:00Z".parse().expect("a time"));
        unread.read(|_| Some(&closed));

        assert!(matches!(
            unread.of(&closed),
            Unread::Taken(Write::Reopen, _)
        ));
        assert!(unread.of(&closed).takes(Write::Close, &closed));

        unread.read(|_| Some(&closed));
        assert!(
            matches!(unread.of(&closed), Unread::Taken(Write::Reopen, _)),
            "the same read again"
        );

        let mut reopened = closed.clone();
        reopened.status = Status::Open;
        reopened.updated_at = Some("2027-03-01T09:06:00Z".parse().expect("a time"));
        unread.read(|_| Some(&reopened));
        assert_eq!(unread.of(&reopened), Unread::Nothing);
    }

    #[test]
    fn a_read_that_shows_the_bead_changed_some_other_way_forgets_every_write() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(&node, Write::Close);
        unread.answered(&node.key(), Write::Close, false, Some(&node));
        unread.handed(&node, Write::Reopen);
        unread.answered(&node.key(), Write::Reopen, false, Some(&node));

        let mut unlabelled = node.clone();
        unlabelled.status = Status::Closed;
        unlabelled.labels = Vec::new();
        unlabelled.updated_at = Some("2027-03-01T09:05:00Z".parse().expect("a time"));
        unread.read(|_| Some(&unlabelled));

        assert_eq!(unread.of(&unlabelled), Unread::Nothing);
    }

    #[test]
    fn a_closed_bead_offers_no_release_of_its_claim() {
        let mut node = a_node("ark-1");
        node.status = Status::InProgress;
        node.assignee = Some("deckhand".to_string());
        node.anomalies = vec![Anomaly::OrphanClaim { refused: None }];
        let mut unread = UnreadWrites::default();
        unread.handed(&node, Write::Close);
        unread.answered(&node.key(), Write::Close, false, Some(&node));

        assert!(!unread.of(&node).takes(Write::Release, &node));
    }

    #[test]
    fn a_write_to_another_bead_leaves_this_one_alone() {
        let node = awaiting_a_human();
        let other = a_node("ark-2");
        let mut unread = UnreadWrites::default();
        unread.handed(&other, Write::Close);

        assert_eq!(unread.of(&node), Unread::Nothing);
    }
}
