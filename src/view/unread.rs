//! The writes made from the bead window that no read of their bead has
//! caught up with, and what each leaves the bead taking.
//!
//! The window draws a bead as it was last read, and a write changes the bead
//! before any read can say so. So from the press until bd answers, the bead
//! takes no further write and the window says one is under way. Once bd has
//! taken it, the window offers what the write leaves the bead taking, until
//! a read begun since bd took it lands.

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
    /// None, and the agents are yet to be listed since the window opened, so
    /// nothing vouches for a claim still having no live agent.
    AgentsUnlisted,
    /// A write handed to bd, which has yet to answer.
    UnderWay(Write),
    /// The last write bd took, with what the writes bd took leave the bead
    /// taking.
    Taken(Write, Standing),
}

impl Unread {
    /// What `node` takes, given what no read of it has said: nothing while a
    /// write is under way, and what bd left it taking once a write is taken.
    pub fn standing(self, node: &Node) -> Option<Standing> {
        match self {
            Unread::Nothing => Some(Standing::of(node)),
            Unread::AgentsUnlisted => Some(Standing::of(node).before_a_listing()),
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
    agents_unlisted: bool,
}

#[derive(Debug)]
struct Made {
    bead: BeadKey,
    write: Write,
    /// When bd took the write, once it has.
    taken: Option<DateTime<Utc>>,
}

impl UnreadWrites {
    /// `write` handed to bd for `bead`.
    pub fn handed(&mut self, bead: BeadKey, write: Write) {
        self.made.push(Made {
            bead,
            write,
            taken: None,
        });
    }

    /// Whether the agents have been listed since the window opened, which a
    /// release waits for.
    pub fn agents_listed(&mut self, listed: bool) {
        self.agents_unlisted = !listed;
    }

    /// bd's answer, at `at`, to the first write to `bead` it had yet to
    /// answer. A refused write changed nothing and is forgotten.
    pub fn answered(&mut self, bead: &BeadKey, write: Write, refused: bool, at: DateTime<Utc>) {
        let Some(made) = self
            .made
            .iter()
            .position(|made| made.taken.is_none() && made.bead == *bead && made.write == write)
        else {
            return;
        };
        if refused {
            self.made.remove(made);
        } else {
            self.made[made].taken = Some(at);
        }
    }

    /// A read has landed, with `node` finding a bead in it and `read_at`
    /// saying when it began reading a project. A taken write is forgotten
    /// once the read no longer holds its bead, or began reading the bead's
    /// project once bd had taken the write. A read begun before that may
    /// show the bead as it stood before the write, whatever it shows.
    /// Reports whether any was forgotten.
    pub fn read<'a>(
        &mut self,
        node: impl Fn(&BeadKey) -> Option<&'a Node>,
        read_at: impl Fn(&str) -> Option<DateTime<Utc>>,
    ) -> bool {
        let unread = self.made.len();
        self.made.retain(|made| {
            let Some(taken) = made.taken else {
                return true;
            };
            node(&made.bead).is_some()
                && !read_at(&made.bead.project).is_some_and(|read| read >= taken)
        });
        self.made.len() != unread
    }

    /// Where the writes made to `node` stand: each taken one changes what
    /// it changes of the bead as last read, in the order bd took them.
    pub fn of(&self, node: &Node) -> Unread {
        let (nothing_made, mut standing) = if self.agents_unlisted {
            let standing = Standing::of(node).before_a_listing();
            (Unread::AgentsUnlisted, standing)
        } else {
            (Unread::Nothing, Standing::of(node))
        };
        let mut last = None;
        for made in self.made.iter().filter(|made| node.is(&made.bead)) {
            if made.taken.is_none() {
                return Unread::UnderWay(made.write);
            }
            standing = standing.after(made.write);
            last = Some(made.write);
        }
        last.map_or(nothing_made, |write| Unread::Taken(write, standing))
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
        node
    }

    /// The instant `minute` minutes past nine.
    fn at(minute: u32) -> DateTime<Utc> {
        format!("2027-03-01T09:{minute:02}:00Z")
            .parse()
            .expect("a time")
    }

    /// A read holding `node` that began reading its project at `began`, and
    /// read no other project.
    fn a_read(unread: &mut UnreadWrites, node: &Node, began: DateTime<Utc>) {
        unread.read(
            |bead| node.is(bead).then_some(node),
            |project| (project == node.project).then_some(began),
        );
    }

    /// Everything but a release stands on the bead as it was read, so nothing
    /// else waits for the agents, and a write bd has taken since lets no
    /// release through early.
    #[test]
    fn only_a_release_waits_for_the_agents_to_be_listed() {
        let mut node = a_node("ark-1");
        node.status = Status::InProgress;
        node.assignee = Some("carter".to_string());
        node.anomalies = vec![Anomaly::OrphanClaim { refused: None }];
        let mut unread = UnreadWrites::default();
        let listed = unread.of(&node).taken(&node);
        assert!(listed.contains(&Write::Release));

        unread.agents_listed(false);
        let mut unlisted = listed.clone();
        unlisted.retain(|write| *write != Write::Release);
        assert_eq!(unread.of(&node).taken(&node), unlisted);

        unread.handed(node.key(), Write::Comment);
        unread.answered(&node.key(), Write::Comment, false, at(1));
        assert_eq!(unread.of(&node).taken(&node), unlisted);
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
        unread.handed(node.key(), Write::Comment);

        assert_eq!(unread.of(&node), Unread::UnderWay(Write::Comment));
        assert_eq!(unread.of(&node).taken(&node), Vec::<Write>::new());
        assert!(!unread.of(&node).awaits_a_human(&node));
    }

    #[test]
    fn a_taken_response_leaves_the_bead_closed_until_a_read_begun_since_lands() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(node.key(), Write::Respond);
        unread.answered(&node.key(), Write::Respond, false, at(1));

        assert!(matches!(unread.of(&node), Unread::Taken(Write::Respond, _)));
        assert_eq!(
            unread.of(&node).taken(&node),
            [Write::Comment, Write::Reopen, Write::Priority]
        );

        a_read(&mut unread, &node, at(0));
        assert!(
            matches!(unread.of(&node), Unread::Taken(..)),
            "a read begun before bd took it"
        );

        let mut closed = node.clone();
        closed.status = Status::Closed;
        a_read(&mut unread, &closed, at(1));
        assert_eq!(unread.of(&closed), Unread::Nothing);
    }

    #[test]
    fn a_read_begun_since_a_write_was_taken_says_how_the_bead_stands_whatever_it_shows() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(node.key(), Write::Respond);
        unread.answered(&node.key(), Write::Respond, false, at(1));

        a_read(&mut unread, &node, at(2));

        assert_eq!(unread.of(&node), Unread::Nothing);
    }

    #[test]
    fn a_read_of_another_project_catches_up_with_nothing() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(node.key(), Write::Respond);
        unread.answered(&node.key(), Write::Respond, false, at(1));

        unread.read(|_| Some(&node), |_| None);

        assert!(matches!(unread.of(&node), Unread::Taken(..)));
    }

    #[test]
    fn a_taken_write_is_forgotten_once_a_read_no_longer_holds_its_bead() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(node.key(), Write::Dismiss);
        unread.answered(&node.key(), Write::Dismiss, false, at(1));

        unread.read(|_| None, |_| Some(at(0)));

        assert_eq!(unread.of(&node), Unread::Nothing);
    }

    #[test]
    fn a_refused_write_is_forgotten() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(node.key(), Write::Respond);
        unread.answered(&node.key(), Write::Respond, true, at(1));

        assert_eq!(unread.of(&node), Unread::Nothing);
    }

    #[test]
    fn a_taken_comment_holds_until_a_read_begun_since_lands() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(node.key(), Write::Comment);
        unread.answered(&node.key(), Write::Comment, false, at(1));

        assert!(matches!(unread.of(&node), Unread::Taken(Write::Comment, _)));
        assert!(unread.of(&node).awaits_a_human(&node));

        a_read(&mut unread, &node, at(0));
        assert!(
            matches!(unread.of(&node), Unread::Taken(Write::Comment, _)),
            "a read begun before bd took it"
        );

        a_read(&mut unread, &node, at(1));
        assert_eq!(unread.of(&node), Unread::Nothing);
    }

    #[test]
    fn a_taken_write_changes_only_what_it_changes_of_the_bead_as_last_read() {
        let mut node = a_node("ark-1");
        node.status = Status::InProgress;
        node.assignee = Some("deckhand".to_string());
        node.anomalies = vec![Anomaly::OrphanClaim { refused: None }];
        let mut unread = UnreadWrites::default();
        unread.handed(node.key(), Write::Release);
        unread.answered(&node.key(), Write::Release, false, at(1));

        let mut labelled_meanwhile = node.clone();
        labelled_meanwhile.labels = vec![NEEDS_A_HUMAN.to_string()];
        a_read(&mut unread, &labelled_meanwhile, at(0));

        let unread = unread.of(&labelled_meanwhile);
        assert!(matches!(unread, Unread::Taken(Write::Release, _)));
        assert_eq!(
            unread.taken(&labelled_meanwhile),
            [
                Write::Respond,
                Write::Dismiss,
                Write::Comment,
                Write::Close,
                Write::Defer,
                Write::Priority
            ]
        );
    }

    #[test]
    fn a_taken_deferral_or_release_leaves_the_bead_open_whatever_an_earlier_read_shows() {
        for write in [Write::Defer, Write::Release] {
            let mut node = a_node("ark-1");
            node.status = Status::InProgress;
            node.assignee = Some("deckhand".to_string());
            node.anomalies = vec![Anomaly::OrphanClaim { refused: None }];
            let mut unread = UnreadWrites::default();
            unread.handed(node.key(), write);
            unread.answered(&node.key(), write, false, at(1));

            let mut closed_meanwhile = node.clone();
            closed_meanwhile.status = Status::Closed;
            a_read(&mut unread, &closed_meanwhile, at(0));

            assert_eq!(
                unread.of(&closed_meanwhile).taken(&closed_meanwhile),
                [Write::Comment, Write::Close, Write::Defer, Write::Priority],
                "after {write:?}"
            );
        }
    }

    #[test]
    fn a_write_still_under_way_holds_the_bead_after_one_taken_before_it() {
        let node = awaiting_a_human();
        let mut unread = UnreadWrites::default();
        unread.handed(node.key(), Write::Close);
        unread.handed(node.key(), Write::Reopen);
        unread.answered(&node.key(), Write::Close, false, at(1));

        assert_eq!(unread.of(&node), Unread::UnderWay(Write::Reopen));

        unread.answered(&node.key(), Write::Reopen, false, at(2));
        assert!(
            unread.of(&node).awaits_a_human(&node),
            "closed, then reopened"
        );
    }

    #[test]
    fn each_read_catches_up_with_the_writes_taken_before_it_began() {
        let node = awaiting_a_human();
        let mut closed = node.clone();
        closed.status = Status::Closed;
        let mut unread = UnreadWrites::default();
        unread.handed(node.key(), Write::Close);
        unread.answered(&node.key(), Write::Close, false, at(1));
        unread.handed(node.key(), Write::Reopen);
        unread.answered(&node.key(), Write::Reopen, false, at(3));
        unread.handed(node.key(), Write::Close);
        unread.answered(&node.key(), Write::Close, false, at(5));

        for (read, began, when) in [
            (&node, 0, "before them all"),
            (&closed, 2, "between the first close and the reopen"),
            (&node, 4, "between the reopen and the second close"),
        ] {
            a_read(&mut unread, read, at(began));
            assert!(
                matches!(unread.of(read), Unread::Taken(Write::Close, _)),
                "a read begun {when}"
            );
            assert!(
                !unread.of(read).takes(Write::Close, read),
                "a read begun {when}"
            );
        }

        a_read(&mut unread, &closed, at(5));
        assert_eq!(unread.of(&closed), Unread::Nothing);
    }

    #[test]
    fn a_closed_bead_offers_no_release_of_its_claim() {
        let mut node = a_node("ark-1");
        node.status = Status::InProgress;
        node.assignee = Some("deckhand".to_string());
        node.anomalies = vec![Anomaly::OrphanClaim { refused: None }];
        let mut unread = UnreadWrites::default();
        unread.handed(node.key(), Write::Close);
        unread.answered(&node.key(), Write::Close, false, at(1));

        assert!(!unread.of(&node).takes(Write::Release, &node));
    }

    #[test]
    fn a_deferred_bead_offers_no_release_of_its_claim() {
        let mut node = a_node("ark-1");
        node.status = Status::InProgress;
        node.assignee = Some("deckhand".to_string());
        node.anomalies = vec![Anomaly::OrphanClaim { refused: None }];
        let mut unread = UnreadWrites::default();
        unread.handed(node.key(), Write::Defer);
        unread.answered(&node.key(), Write::Defer, false, at(1));

        assert!(!unread.of(&node).takes(Write::Release, &node));
    }

    #[test]
    fn a_write_to_another_bead_leaves_this_one_alone() {
        let node = awaiting_a_human();
        let other = a_node("ark-2");
        let mut unread = UnreadWrites::default();
        unread.handed(other.key(), Write::Close);

        assert_eq!(unread.of(&node), Unread::Nothing);
    }
}
