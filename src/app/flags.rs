//! What a drawing says is wrong because of what a listing of the agents
//! holds or lacks.
//!
//! A view keeps a listing for a while, and a bead can change meanwhile: a
//! seat that starts and claims one is in no listing kept from before. So the
//! collection asks what a drawing newly says is wrong, and lists the agents
//! again before it shows it.

use std::collections::BTreeSet;

use crate::config::Join;
use crate::model::anomaly::Anomaly;
use crate::model::join::{BeadKey, Conflict};
use crate::model::snapshot::{Node, Snapshot};
use crate::model::types::PaneKey;
use crate::model::watching::Watching;

/// One thing a drawing says is wrong. A claim that has changed hands is
/// another flag, though the bead is the same and its row says the same, and
/// so is a closed bead that has come to name another pane.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Flag {
    /// A claim with no live agent.
    OrphanClaim {
        bead: BeadKey,
        claim: Claim,
        refused: Option<Conflict>,
    },
    /// A closed bead whose pane is still open.
    StalePane { bead: BeadKey, pane: PaneKey },
    /// A bead watched by agents herdr reports in no pane: how many, of which
    /// sessions watching it.
    WatchedFromNoPane {
        bead: BeadKey,
        unreported: usize,
        watched_by: Option<Vec<String>>,
    },
    /// Beads and panes that disagree about who works what.
    Conflict(Conflict),
}

/// Whose a claim is: the bead's assignee, and the pane and the agent session
/// its metadata names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Claim {
    assignee: Option<String>,
    pane: Option<String>,
    agent_session: Option<String>,
}

/// Every flag of `snapshot`'s that rests on a listing, in the trees it hides
/// as in the ones it shows.
pub(super) fn resting_on_a_listing(snapshot: &Snapshot, join: &Join) -> BTreeSet<Flag> {
    snapshot
        .collected
        .iter()
        .flat_map(|tree| &tree.beads)
        .flat_map(|node| on(node, join))
        .chain(snapshot.conflicts.iter().cloned().map(Flag::Conflict))
        .collect()
}

fn on<'a>(node: &'a Node, join: &'a Join) -> impl Iterator<Item = Flag> + 'a {
    let watched_from_no_pane = match node.watching {
        Watching::Known { unreported, .. } if unreported > 0 => Some(Flag::WatchedFromNoPane {
            bead: node.key(),
            unreported,
            watched_by: node.watched_by.clone(),
        }),
        Watching::Known { .. } | Watching::Unknown => None,
    };
    node.anomalies
        .iter()
        .filter_map(|anomaly| match anomaly {
            Anomaly::OrphanClaim { refused } => Some(Flag::OrphanClaim {
                bead: node.key(),
                claim: Claim {
                    assignee: node.assignee.clone(),
                    pane: node.metadata.get(&join.pane_key).cloned(),
                    agent_session: node.metadata.get(&join.agent_session_key).cloned(),
                },
                refused: refused.clone(),
            }),
            Anomaly::StalePane => node.agent.as_ref().map(|agent| Flag::StalePane {
                bead: node.key(),
                pane: agent.pane.clone(),
            }),
            Anomaly::StaleClaim { .. } | Anomaly::Unwatched => None,
        })
        .chain(watched_from_no_pane)
}
