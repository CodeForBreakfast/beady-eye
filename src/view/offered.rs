//! Which light-touch writes a bead takes, which both the bead window and a
//! writable bead's page offer from.

use crate::model::anomaly::Anomaly;
use crate::model::snapshot::Node;
use crate::model::types::Status;
use crate::view::Write;

/// Every write, in the order a bead offers them. A response and its
/// dismissal come first, because a bead that takes them is waiting on one.
pub const IN_ORDER: [Write; 8] = [
    Write::Respond,
    Write::Dismiss,
    Write::Comment,
    Write::Reopen,
    Write::Close,
    Write::Defer,
    Write::Priority,
    Write::Release,
];

/// Whether `node` takes `write`, read from the bead's status, labels and
/// anomalies alone, never from where it sits in a tree.
pub fn takes(write: Write, node: &Node) -> bool {
    Standing::of(node).takes(write)
}

/// What decides which writes a bead takes: whether it is closed, whether it
/// is labelled as needing a human, and whether bdi flags its claim as having
/// no live agent.
///
/// A response and its dismissal are for a bead bd says needs a human, which
/// is one labelled so and not closed. A release is for a claim bdi flags,
/// and only a viewer that reads agents can flag one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Standing {
    closed: bool,
    needs_a_human: bool,
    releasable: bool,
}

impl Standing {
    /// The bead as `node` was read.
    pub fn of(node: &Node) -> Self {
        Standing {
            closed: node.status == Status::Closed,
            needs_a_human: node.needs_a_human(),
            releasable: released_from(node).is_some(),
        }
    }

    /// The bead as bd leaves it once it has made `write`: a response, a
    /// dismissal and a close each close it, which leaves no claim bdi flags,
    /// a reopen opens it, a deferral leaves it deferred, which leaves no
    /// claim bdi flags either, and a release lets go of the claim and leaves
    /// it open. The rest leave what it takes alone.
    pub fn after(self, write: Write) -> Self {
        match write {
            Write::Respond | Write::Dismiss | Write::Close => Standing {
                closed: true,
                releasable: false,
                ..self
            },
            Write::Reopen => Standing {
                closed: false,
                ..self
            },
            Write::Defer | Write::Release => Standing {
                closed: false,
                releasable: false,
                ..self
            },
            Write::Comment | Write::Priority => self,
        }
    }

    /// The bead before its agents have been listed since the reader came to
    /// it, which leaves no word fresh enough to release its claim on.
    pub fn before_a_listing(self) -> Self {
        Standing {
            releasable: false,
            ..self
        }
    }

    /// Whether bd's `human` commands answer the bead.
    pub fn awaits_a_human(self) -> bool {
        self.needs_a_human && !self.closed
    }

    /// Whether the bead takes `write`.
    pub fn takes(self, write: Write) -> bool {
        match write {
            Write::Comment | Write::Priority => true,
            Write::Close | Write::Defer => !self.closed,
            Write::Reopen => self.closed,
            Write::Respond | Write::Dismiss => self.awaits_a_human(),
            Write::Release => self.releasable,
        }
    }

    /// The writes the bead takes, in the order a bead offers them.
    pub fn taken(self) -> impl Iterator<Item = Write> {
        IN_ORDER.into_iter().filter(move |&write| self.takes(write))
    }
}

/// The holder a release of `node`'s claim names, where bdi flags the claim
/// as having no live agent.
pub fn released_from(node: &Node) -> Option<&str> {
    node.anomalies
        .iter()
        .any(|anomaly| matches!(anomaly, Anomaly::OrphanClaim { .. }))
        .then_some(node.assignee.as_deref())
        .flatten()
}
