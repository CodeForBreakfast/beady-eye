//! Which light-touch writes a bead takes, which both the bead window and a
//! writable bead's page offer from.

use crate::collect::bd::NEEDS_A_HUMAN;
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
///
/// A response and its dismissal are for a bead bd says needs a human. A
/// release is for a claim bdi flags as having no live agent, and only a
/// viewer that reads agents can flag one.
pub fn takes(write: Write, node: &Node) -> bool {
    let closed = node.status == Status::Closed;
    match write {
        Write::Comment | Write::Priority => true,
        Write::Close | Write::Defer => !closed,
        Write::Reopen => closed,
        Write::Respond | Write::Dismiss => {
            !closed && node.labels.iter().any(|label| label == NEEDS_A_HUMAN)
        }
        Write::Release => released_from(node).is_some(),
    }
}

/// The writes `node` takes, in the order a bead offers them.
pub fn taken_by(node: &Node) -> impl Iterator<Item = Write> + '_ {
    IN_ORDER.into_iter().filter(|&write| takes(write, node))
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
