//! What each tracker is asked for, and what survives between asks.
//!
//! One module for reading a single project — the calls, and what each failure
//! along them means — and one for the standing set of those reads, which is
//! what lets a collection name one project and still draw every other. Beside
//! them is the refresh path: when each project asks to be read again, and the
//! queue its reads wait in, driven alike by a view and by the watcher, which
//! holds what the reads said for consumers with no view of their own. Apart
//! from both is the look `bdi gates` takes at each tracker's gh:pr gates. It
//! sits between `collect/`, which runs the programs, and `model/`, which
//! joins what they said; it names neither `view/` nor `tui/`.

mod armed;
mod bearing;
mod collection;
mod cover;
mod due;
mod flags;
pub mod gates;
mod outstanding;
mod reading;
mod reading_trackers;
mod reload;
mod tracker;
mod watcher;
mod watching;

pub use armed::{armed_unread, Armed, Arming};
pub use collection::{run, Asked, Awaited, CameBack, Collection, Focused, Looked, Wanted, Watched};
pub use due::due_after;
pub use outstanding::Outstanding;
pub use reading::Reading;
pub use reading_trackers::{ReadingTrackers, Refreshing, Watching};
pub use reload::{reads_under, Parses, Reload, Reloaded, CHECKED_EVERY};
pub use watcher::{allocate_from_one_arena, hold, raise_the_open_files_limit, serve, Hold};

/// The fake trackers and panes both halves read in their tests.
///
/// Every tracker here answers in beads and sets, and every provider in panes,
/// which is what each seam carries — so a test on either side of one is
/// reading the same thing rather than its own idea of it, and none of them
/// knows how a real one is asked.
#[cfg(test)]
pub(crate) mod fixtures {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use chrono::{DateTime, TimeDelta, Utc};

    use crate::collect::agents::testing::{pane, titled, Fake as Provider};
    use crate::collect::bd::parse_beads;
    use crate::collect::run::{FailureKind, RunFailure};
    use crate::collect::tracker::testing::{Fake, Fakes};
    use crate::collect::tracker::{OpenFailure, Tracker, Trackers};
    use crate::config::{Config, Project};
    use crate::model::snapshot::{Node, Tree};
    use crate::model::types::{Bead, PaneStatus};

    use super::{Asked, Outstanding, Wanted};

    pub(super) const DUNWICH: &str = "/srv/work/dunwich";
    pub(super) const FERRY: &str = "/srv/work/ferry";

    /// One project's tracker: an epic over two tasks, one of them naming the
    /// pane working it. Every row carries its own `parent` as well as the
    /// edge, because a tracker writes both.
    pub(super) const DUNWICH_TREE: &str = r#"[
      {"id":"dun-7","title":"lift the ground station","status":"in_progress",
       "priority":1,"issue_type":"epic"},
      {"id":"dun-7.1","title":"re-point the dish","status":"in_progress","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task",
       "metadata":{"agent_pane":"w:p1"}},
      {"id":"dun-7.2","title":"lay the feeder cable","status":"open","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task"}
    ]"#;

    /// Two trackers that chose the same id prefix, which no one coordinates.
    pub(super) const COLLIDING_TREE: &str = r#"[
      {"id":"x-1","title":"the shared prefix","status":"in_progress",
       "priority":1,"issue_type":"epic"},
      {"id":"x-1.1","title":"the colliding id","status":"in_progress","parent":"x-1",
       "dependencies":[{"depends_on_id":"x-1","type":"parent-child"}],
       "priority":2,"issue_type":"task"}
    ]"#;

    /// `w:p1` is on a bead; `w:p9` is a session on none.
    pub(super) fn panes() -> Provider {
        Provider::holding(vec![
            titled(pane("w:p1", DUNWICH, PaneStatus::Working), "the dish"),
            pane("w:p9", DUNWICH, PaneStatus::Idle),
        ])
    }

    /// A provider that is there and holds no pane at all.
    pub(super) fn no_panes() -> Provider {
        Provider::holding(Vec::new())
    }

    /// Rows as a test writes them, read into the beads a tracker answers with.
    pub(super) fn beads(rows: &str) -> Vec<Bead> {
        parse_beads(rows).expect("the rows parse")
    }

    pub(crate) fn arkham() -> Wanted {
        Wanted::Project("arkham".to_string())
    }

    pub(crate) fn ferry() -> Wanted {
        Wanted::Project("ferry".to_string())
    }

    /// How long the collections these tests build may go unanswered. A round
    /// number the instants are written against, rather than the configured
    /// default: what they assert is which mark a wait produces, not what the
    /// deadline is.
    pub(crate) const PATIENCE: TimeDelta = TimeDelta::seconds(30);

    /// A window long enough that nothing in a test falls out of it, so a read
    /// is asked for and demonstrably not sent.
    pub(crate) const A_LONG_WINDOW: TimeDelta = TimeDelta::seconds(30);

    /// What is outstanding with no window in front of it, which is what
    /// every test about something other than the window wants: the read goes
    /// the first time `sends` is called, so a test that drives the loop over a
    /// fixed list of events and stops sees it sent.
    ///
    /// A window of nothing is a setting `bdi` could be run at rather than a
    /// stand-in: `WINDOW` is the only value production uses, and the tests
    /// that are about the window say so by naming one.
    pub(crate) fn at_once() -> Outstanding {
        Outstanding::waiting(PATIENCE, TimeDelta::zero())
    }

    /// The reads that reached the collector, in order.
    ///
    /// Every test but the ones about a config the reader has written is
    /// asking about these, and a run with no file to look at puts nothing
    /// else on the channel — so a `Reloaded` reaching here is a loop that
    /// told the collector about a config nobody wrote.
    pub(crate) fn reads(asked: impl IntoIterator<Item = Asked>) -> Vec<Wanted> {
        asked.into_iter().map(read).collect()
    }

    /// One of them.
    pub(crate) fn read(asked: Asked) -> Wanted {
        match asked {
            Asked::Read(wanted) => wanted,
            Asked::Reloaded(cfg) => {
                panic!("nobody wrote a config, and the collector was sent {cfg:?}")
            }
            Asked::Focused(focused) => {
                panic!("nothing focused the forest, and the collector was sent {focused:?}")
            }
            Asked::Look => panic!("no look was due, and the collector was sent one"),
        }
    }

    pub(super) fn now() -> DateTime<Utc> {
        "2026-08-30T12:00:00Z".parse().expect("the instant parses")
    }

    pub(super) fn one_project() -> Config {
        Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"
"#
        ))
        .expect("the config parses")
    }

    /// The one project, as the reader has just rewritten its entry: the same
    /// tracker at the same path, reached with a credential command that was
    /// not there before.
    pub(super) fn one_project_reached_with_a_credential() -> Config {
        Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"
credential_command = "pass show dunwich"
"#
        ))
        .expect("the config parses")
    }

    /// The one project, as the reader has just written a tree of their own
    /// into `[roots.explicit]`: the same tracker, reached the same way, with
    /// one more root asked of it.
    ///
    /// The root is a bead an edge already places, so what naming it changes
    /// is the forest and nothing about what the tracker is asked — which is
    /// the case a fingerprint cannot see.
    pub(super) fn one_project_with_a_root_named() -> Config {
        Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"

[roots.explicit]
dunwich = ["dun-7.1"]
"#
        ))
        .expect("the config parses")
    }

    pub(super) fn two_projects() -> Config {
        Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"

[[projects]]
name = "ferry"
path = "{FERRY}"
"#
        ))
        .expect("the config parses")
    }

    /// Dunwich's tracker holding `rows` in place of its usual tree, with the
    /// same task ready and the same task blocked from outside it.
    pub(super) fn dunwich_holding(rows: &str) -> Fake {
        Fake::holding(beads(rows))
            .ready(["dun-7.2"])
            .blocked("dun-7.1", &["dun-9"])
    }

    /// Dunwich's tracker as a healthy single-project run finds it.
    pub(super) fn dunwich_tracker() -> Fake {
        dunwich_holding(DUNWICH_TREE)
    }

    /// The one project's trackers, with dunwich's staged as `tracker`.
    pub(super) fn dunwich_with(tracker: Fake) -> Fakes {
        Fakes::default().with("dunwich", tracker)
    }

    /// The one project's trackers as a healthy run finds them.
    pub(super) fn dunwich() -> Fakes {
        dunwich_with(dunwich_tracker())
    }

    /// One of the two trackers that chose the same prefix.
    pub(super) fn colliding_tracker() -> Fake {
        Fake::holding(beads(COLLIDING_TREE))
    }

    /// Both projects' trackers, each holding the colliding tree.
    pub(super) fn colliding_trackers() -> Fakes {
        Fakes::default()
            .with("dunwich", colliding_tracker())
            .with("ferry", colliding_tracker())
    }

    pub(super) fn failing(kind: FailureKind) -> RunFailure {
        RunFailure {
            kind,
            program: "bd".to_string(),
            detail: "bd could not read the tracker".to_string(),
            unreadable: None,
            ran: None,
        }
    }

    pub(super) fn node<'a>(tree: &'a Tree, id: &str) -> &'a Node {
        tree.beads
            .iter()
            .find(|n| n.id == id)
            .unwrap_or_else(|| panic!("{id} is among the beads"))
    }

    /// Trackers that hold one project's read back until the test lets it
    /// go, and remember whether the clock let it go instead.
    ///
    /// The fingerprint is the first question every project's read asks, so
    /// it is where the read is held. A test lets the read go only from
    /// something that has to happen while it is still held, such as the
    /// watcher being told of another project. So a hold the clock let go is
    /// one that thing waited behind. The deadline is only what a wait that
    /// would never end is reported in.
    pub(crate) struct HeldBack {
        inner: Fakes,
        held: &'static str,
        let_go: Mutex<bool>,
        was_let_go: Condvar,
        waited_alone: Mutex<bool>,
    }

    impl HeldBack {
        const ALONE: Duration = Duration::from_secs(5);

        /// `inner`, with `held`'s read held back.
        pub(crate) fn holding(inner: Fakes, held: &'static str) -> Self {
            Self {
                inner,
                held,
                let_go: Mutex::new(false),
                was_let_go: Condvar::new(),
                waited_alone: Mutex::new(false),
            }
        }

        pub(crate) fn let_go(&self) {
            *self.let_go.lock().unwrap() = true;
            self.was_let_go.notify_all();
        }

        /// Whether the held read went on only once the clock let it go.
        pub(crate) fn waited_alone(&self) -> bool {
            *self.waited_alone.lock().unwrap()
        }

        fn hold(&self, project: &str) {
            if project != self.held {
                return;
            }
            let let_go = self.let_go.lock().unwrap();
            let (let_go, waited) = self
                .was_let_go
                .wait_timeout_while(let_go, Self::ALONE, |let_go| !*let_go)
                .unwrap();
            drop(let_go);
            if waited.timed_out() {
                *self.waited_alone.lock().unwrap() = true;
            }
        }
    }

    impl Trackers for HeldBack {
        fn of(&self, project: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure> {
            Ok(Box::new(Holding {
                back: self,
                project: project.name.clone(),
                inner: self.inner.of(project)?,
            }))
        }
    }

    /// One project's tracker as `HeldBack` hands it out.
    struct Holding<'h> {
        back: &'h HeldBack,
        project: String,
        inner: Box<dyn Tracker + 'h>,
    }

    impl Tracker for Holding<'_> {
        fn fingerprint(&self) -> Option<Result<String, RunFailure>> {
            self.back.hold(&self.project);
            self.inner.fingerprint()
        }

        fn all(&self) -> Result<Vec<Arc<Bead>>, RunFailure> {
            self.inner.all()
        }

        fn ready(&self) -> Result<BTreeSet<String>, RunFailure> {
            self.inner.ready()
        }

        fn blocked(&self) -> Result<BTreeMap<String, Vec<String>>, RunFailure> {
            self.inner.blocked()
        }
    }
}
