//! What more than one of the loop's tests is built out of.
//!
//! A fixture used on one side of a seam belongs in the module that side is
//! in; these are the ones both sides want.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::app::{Awaited, Wanted};
use crate::config::Scope;
use crate::model::snapshot::{a_provider, Filter, ProviderState, Snapshot, TrackerFailure, Tree};

/// Long enough that a thread which was going to report has, and short
/// enough that a test waiting in vain is not a hang.
pub(in crate::tui) const A_MOMENT: Duration = Duration::from_secs(5);

pub(in crate::tui) use crate::app::fixtures::{arkham, ferry, PATIENCE};

/// A collection reading `wanted`, asked for at `asked_at`.
///
/// The instant is handed in rather than taken from the clock, because what a
/// project line says about a collection turns on how long it has been waiting
/// — so a test that could not place the ask against the instant it draws at
/// could not say which mark it expected.
pub(in crate::tui) fn reading(wanted: Wanted, asked_at: DateTime<Utc>) -> Awaited {
    Awaited {
        wanted,
        asked_at,
        patience: PATIENCE,
    }
}

/// A snapshot of one unremarkable tree. Nothing the loop does depends on
/// what is in one, only on when it arrives.
pub(in crate::tui) fn a_snapshot() -> Snapshot {
    let tree = Arc::new(Tree {
        project: "arkham".to_string(),
        root: "a-1".to_string(),
        title: "the only tree there is".to_string(),
        ..Tree::tracker_unreachable(
            "arkham",
            "a-1",
            TrackerFailure::Unavailable {
                command: None,
                said: None,
                unanswered: false,
            },
        )
    });

    Snapshot {
        generated_at: Utc::now(),
        agents: a_provider(ProviderState::Answering),
        filter: Filter::LiveAgents,
        trees: vec![Arc::clone(&tree)],
        hidden_trees: Vec::new(),
        failed_projects: Vec::new(),
        unattributed: Vec::new(),
        unconfigured: Vec::new(),
        conflicts: Vec::new(),
        projects_named_without_git: Vec::new(),
        unanswered_by_the_watcher: Vec::new(),
        behind_the_journal: Vec::new(),
        watcher_down: false,
        watched_by_unknown: Vec::new(),
        read_at: BTreeMap::new(),
        vouched_elsewhere: Default::default(),
        speaks_until: BTreeMap::new(),
        agents_listed_at: None,
        agents_due_at: None,
        read_for_a_pane: BTreeSet::new(),
        collected: vec![tree],
        out_of_focus: BTreeSet::new(),
        projects: vec!["arkham".to_string()],
        views: Vec::new(),
        scope: Scope::default(),
    }
}
