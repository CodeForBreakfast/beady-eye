//! A bead's comments, read for the bead window in turn on a thread of their
//! own, so that a tracker slow to answer never holds the screen.

use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

use crate::collect::bd::Cli;
use crate::collect::environment::EnvironmentCache;
use crate::collect::run::RealRunner;
use crate::collect::tracker::OpenFailure;
use crate::config::Project;
use crate::model::join::BeadKey;
use crate::model::types::Comment;

/// Where a bead's comments are asked for.
pub trait Comments {
    /// Read `bead`'s comments from `project`'s tracker, and say what they
    /// are once bd has answered.
    fn read(&self, project: &Project, bead: BeadKey);
}

/// What a read of a bead's comments brought back, and the bead it was of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commented {
    pub bead: BeadKey,
    pub read: Result<Vec<Comment>, OpenFailure>,
}

/// Reads comments through bd, one bead at a time in the order they were
/// asked for, with every answer sent on to the channel it was made with.
pub struct Reader {
    queue: Sender<(Project, BeadKey)>,
}

impl Reader {
    /// A reader that opens each project as `bdi` reads it, with the
    /// environment an earlier run captured where that still holds, and
    /// gives each bd no longer than `deadline`.
    pub fn new<A: From<Commented> + Send + 'static>(
        answers: Sender<A>,
        deadline: Duration,
    ) -> Self {
        Self::reading(answers, move |project, bead| {
            Cli::new(&RealRunner)
                .waiting_at_most(deadline)
                .caching_environments(EnvironmentCache::here())
                .comments(project, bead)
        })
    }

    fn reading<A: From<Commented> + Send + 'static>(
        answers: Sender<A>,
        read: impl Fn(&Project, &str) -> Result<Vec<Comment>, OpenFailure> + Send + 'static,
    ) -> Self {
        let (queue, queued) = mpsc::channel::<(Project, BeadKey)>();
        thread::spawn(move || {
            for (project, bead) in queued {
                let read = read(&project, &bead.id);
                if answers.send(Commented { bead, read }.into()).is_err() {
                    return;
                }
            }
        });
        Self { queue }
    }
}

impl Comments for Reader {
    fn read(&self, project: &Project, bead: BeadKey) {
        let _ = self.queue.send((project.clone(), bead));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::run::{FailureKind, RunFailure};
    use std::path::PathBuf;
    use std::time::Duration;

    fn arkham() -> Project {
        toml::from_str("name = \"arkham\"\npath = \"/nowhere/arkham\"").expect("a project")
    }

    fn bead(id: &str) -> BeadKey {
        BeadKey {
            project: "arkham".to_string(),
            id: id.to_string(),
        }
    }

    fn a_comment(text: &str) -> Comment {
        Comment {
            author: "kim".to_string(),
            text: text.to_string(),
            created_at: "2026-10-06T09:20:18Z".parse().expect("a time"),
        }
    }

    #[test]
    fn each_beads_comments_come_back_in_the_order_they_were_asked_for() {
        let (answers, answered) = mpsc::channel::<Commented>();
        let reader = Reader::reading(answers, |project: &Project, id: &str| {
            assert_eq!(project.path, PathBuf::from("/nowhere/arkham"));
            Ok(vec![a_comment(id)])
        });

        reader.read(&arkham(), bead("ark-1"));
        reader.read(&arkham(), bead("ark-2"));

        let wait = Duration::from_secs(10);
        assert_eq!(
            [
                answered.recv_timeout(wait).expect("ark-1 answered"),
                answered.recv_timeout(wait).expect("ark-2 answered"),
            ],
            [
                Commented {
                    bead: bead("ark-1"),
                    read: Ok(vec![a_comment("ark-1")]),
                },
                Commented {
                    bead: bead("ark-2"),
                    read: Ok(vec![a_comment("ark-2")]),
                },
            ]
        );
    }

    #[test]
    fn a_read_bd_refuses_comes_back_as_its_failure() {
        let (answers, answered) = mpsc::channel::<Commented>();
        let refused = OpenFailure::Refused(RunFailure {
            kind: FailureKind::Unavailable,
            program: "bd".to_string(),
            detail: "the server is not answering".to_string(),
            unreadable: None,
            ran: None,
        });
        let given = refused.clone();
        let reader = Reader::reading(answers, move |_: &Project, _: &str| Err(given.clone()));

        reader.read(&arkham(), bead("ark-1"));

        assert_eq!(
            answered
                .recv_timeout(Duration::from_secs(10))
                .expect("answered"),
            Commented {
                bead: bead("ark-1"),
                read: Err(refused),
            }
        );
    }
}
