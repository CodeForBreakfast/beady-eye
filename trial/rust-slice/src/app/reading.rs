//! The projects a run reads, and the poll each of them keeps.
//!
//! The view hands it what came back and asks it what is due.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::model::snapshot::{FailedProject, Snapshot};

use super::armed::Armed;
use super::Wanted;

/// The projects this run reads, and when each asks to be read again.
pub struct Reading {
    polling: Vec<Armed>,
    /// The projects the config names and this run is not reading, each
    /// armed for the collection that reads it on demand.
    unread: Vec<Armed>,
}

impl Reading {
    pub fn of(polling: Vec<Armed>) -> Self {
        Self {
            polling,
            unread: Vec::new(),
        }
    }

    pub fn unread(self, unread: Vec<Armed>) -> Self {
        Self { unread, ..self }
    }

    /// A collection has come back, having read `projects`, after the read
    /// `read` names went out — or nothing, where it was asked for by nobody.
    /// `vouched_elsewhere` dates the rows of each project answered from what
    /// another process read, which vouch for it only from then.
    ///
    /// Every project that read covered now has nothing coming, so this is
    /// where each of them arms its next ask. The only place: a read that
    /// never comes back arms nothing, and the project says its tracker has
    /// stopped answering rather than being quietly polled over.
    pub fn came_back(
        &mut self,
        read: Option<Wanted>,
        projects: &[String],
        speaks_until: &BTreeMap<String, DateTime<Utc>>,
        failed: &[FailedProject],
        now: DateTime<Utc>,
    ) {
        // A project the collection read on demand was read by it as much as
        // any the read named.
        let gained = self.read_on_demand(projects);
        let Some(read) = read else {
            return;
        };
        for project in &mut self.polling {
            let speaks_until = speaks_until.get(project.project()).copied();
            let read_on_demand = gained.iter().any(|named| named == project.project());
            if read_on_demand {
                project.was_read(now, speaks_until);
            } else {
                project.came_back(&read, now, speaks_until);
            }
            let unanswered = failed.iter().any(|f| f.project == project.project());
            if unanswered && (read_on_demand || read.names(project.project())) {
                project.went_unanswered(now);
            }
        }
    }

    /// `drawn` has come back, having read projects that nothing asked for:
    /// those a pane had it read, and those it was the first to need. Each
    /// arms its next ask from that read, but for one with a read of its own
    /// still to come back, which `is_awaited` says and which arms it then.
    pub fn read_unasked(
        &mut self,
        drawn: &Snapshot,
        is_awaited: impl Fn(&str) -> bool,
        now: DateTime<Utc>,
    ) {
        let gained = self.read_on_demand(&drawn.projects);
        for project in &mut self.polling {
            let name = project.project();
            let was_read =
                drawn.read_for_a_pane.contains(name) || gained.iter().any(|gained| gained == name);
            if !was_read || is_awaited(name) {
                continue;
            }
            let speaks_until = drawn.speaks_until.get(name).copied();
            let unanswered = drawn.failed_projects.iter().any(|f| f.project == name);
            project.was_read(now, speaks_until);
            if unanswered {
                project.went_unanswered(now);
            }
        }
    }

    /// The reads the projects that arm themselves are now due to ask for.
    ///
    /// Every project that is due, not the first: several come due together
    /// after a read of everything, and stopping at one would leave the rest
    /// armed in the past.
    pub fn due(&mut self, now: DateTime<Utc>) -> Vec<Wanted> {
        self.polling
            .iter_mut()
            .filter_map(|project| project.asks(now))
            .collect()
    }

    /// The projects nothing has vouched for lately, as `now` finds them.
    pub fn lapsed(&self, now: DateTime<Utc>) -> Vec<String> {
        self.polling
            .iter()
            .filter(|project| project.lapsed(now))
            .map(|project| project.project().to_string())
            .collect()
    }

    /// How long until a project asks for itself or lapses, whichever is
    /// sooner, or nothing where none of them will.
    pub fn next_due_in(&self, now: DateTime<Utc>) -> Option<Duration> {
        self.polling
            .iter()
            .flat_map(|project| [project.asks_in(now), project.lapses_in(now)])
            .flatten()
            .min()
    }

    /// Take the projects a collection has read into what the run reads, and
    /// hand back those it was not reading until now.
    fn read_on_demand(&mut self, read: &[String]) -> Vec<String> {
        let (gained, unread) = std::mem::take(&mut self.unread)
            .into_iter()
            .partition::<Vec<_>, _>(|project| read.iter().any(|named| named == project.project()));
        self.unread = unread;
        if gained.is_empty() {
            return Vec::new();
        }
        let names = gained
            .iter()
            .map(|project| project.project().to_string())
            .collect();
        self.polling.extend(gained);
        names
    }
}
