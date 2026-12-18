//! The reads `bdi read` makes of one project's tracker when a caller asks,
//! of any bead whatever its status or labels. None of them is made by a view,
//! the watcher or `bdi gates`, because reading closed history is a heavy read
//! of a shared server.

use std::path::Path;

use crate::collect::bd;
use crate::collect::run::{Env, Runner};
use crate::config::Project;

/// One read of a tracker, as a caller asks for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read {
    /// One bead, with its comments and the beads that depend on it.
    Bead { id: String },
    /// Every bead of every kind in one of `statuses`, or in any status where
    /// none is named, that carries every label in `labels`.
    Beads {
        statuses: Vec<String>,
        labels: Vec<String>,
    },
    /// The events journal's records after the one numbered `since`, and at
    /// most `limit` of them where one is given.
    Events { since: u64, limit: Option<u64> },
}

impl Read {
    /// bd's subcommand for this read, with every value joined to its flag so
    /// that none can be read as a flag of its own.
    pub fn asked(&self) -> Vec<String> {
        match self {
            Read::Bead { id } => vec![
                "show".into(),
                "--json".into(),
                "--include-comments".into(),
                "--include-dependents".into(),
                format!("--id={id}"),
            ],
            Read::Beads { statuses, labels } => {
                let which = if statuses.is_empty() {
                    "--all".to_string()
                } else {
                    format!("--status={}", statuses.join(","))
                };
                LISTING_EVERY_KIND
                    .into_iter()
                    .map(String::from)
                    .chain([which])
                    .chain(labels.iter().map(|label| format!("--label={label}")))
                    .collect()
            }
            Read::Events { since, limit } => ["events", "tail", "--json"]
                .into_iter()
                .map(String::from)
                .chain([format!("--since={since}")])
                .chain(limit.map(|limit| format!("--limit={limit}")))
                .collect(),
        }
    }
}

/// `bd list` and what it is told to list beside the beads it lists unasked:
/// gates, infrastructure beads, templates and wisps.
const LISTING_EVERY_KIND: [&str; 8] = [
    "list",
    "--json",
    "--include-gates",
    "--include-infra",
    "--include-templates",
    "--include-ephemeral",
    "--limit",
    "0",
];

/// bd's argv for `read` against the tracker in `path` and no other, under
/// bd's `--readonly`.
fn argv(path: &Path, read: &Read) -> Vec<String> {
    ["-C".to_string(), path.to_string_lossy().into_owned()]
        .into_iter()
        .chain(["--readonly".to_string()])
        .chain(read.asked())
        .collect()
}

/// Make `read` of `project`'s tracker, entered and credentialled as `bdi bd`
/// enters it, with `run` running bd as the caller needs it run.
///
/// bd answers an empty success from a tracker whose writers keep no events
/// journal, so the events are read only where the config says they all keep
/// one, and an empty answer then means nothing happened.
pub fn read<T>(
    runner: &dyn Runner,
    project: &Project,
    read: &Read,
    run: impl FnOnce(&[&str], &Env) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    if matches!(read, Read::Events { .. }) && !project.events_journal {
        anyhow::bail!(
            "{} does not set events_journal = true in the config, so bdi cannot say that \
             every writer to its tracker keeps bd's events journal, and an empty answer \
             would not mean nothing happened",
            project.name
        );
    }
    let env = bd::entered(runner, project)?;
    let argv = argv(&project.path, read);
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    run(&argv, &env)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::collect::run::RunFailure;

    /// A runner nothing should reach: a project with no environment command
    /// and no credential command is entered without running anything.
    struct RunsNothing;

    impl Runner for RunsNothing {
        fn run(
            &self,
            program: &str,
            args: &[&str],
            _cwd: Option<&Path>,
            _env: &Env,
        ) -> Result<String, RunFailure> {
            panic!("ran {program} {args:?}")
        }
    }

    fn kadath(events_journal: bool) -> Project {
        let config = crate::config::Config::from_toml(&format!(
            "[[projects]]\nname = \"kadath\"\npath = \"/srv/kadath\"\n\
             events_journal = {events_journal}\n"
        ))
        .expect("the config parses");
        config.projects.into_iter().next().expect("it names kadath")
    }

    /// The argv `read` hands bd for `asked`, or why it handed none.
    fn handed(project: &Project, asked: &Read) -> anyhow::Result<Vec<String>> {
        read(&RunsNothing, project, asked, |argv, _| {
            Ok(argv.iter().map(|word| word.to_string()).collect())
        })
    }

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn a_bead_is_read_whatever_its_status_with_its_comments_and_dependents() {
        let asked = Read::Bead { id: "kad-1".into() };

        assert_eq!(
            handed(&kadath(false), &asked).unwrap(),
            words(
                "-C /srv/kadath --readonly show --json --include-comments \
                 --include-dependents --id=kad-1"
            )
        );
    }

    #[test]
    fn beads_listed_with_no_status_named_are_listed_in_every_status() {
        let asked = Read::Beads {
            statuses: vec![],
            labels: vec![],
        };

        assert_eq!(
            handed(&kadath(false), &asked).unwrap(),
            words(
                "-C /srv/kadath --readonly list --json --include-gates --include-infra \
                 --include-templates --include-ephemeral --limit 0 --all"
            )
        );
    }

    #[test]
    fn beads_listed_by_status_and_label_name_each_to_bd() {
        let asked = Read::Beads {
            statuses: vec!["closed".into(), "deferred".into()],
            labels: vec!["human".into(), "-odd".into()],
        };

        assert_eq!(
            handed(&kadath(false), &asked).unwrap(),
            words(
                "-C /srv/kadath --readonly list --json --include-gates --include-infra \
                 --include-templates --include-ephemeral --limit 0 --status=closed,deferred --label=human --label=-odd"
            )
        );
    }

    #[test]
    fn the_events_are_read_after_a_sequence_number() {
        let asked = Read::Events {
            since: 41,
            limit: Some(5),
        };

        assert_eq!(
            handed(&kadath(true), &asked).unwrap(),
            words("-C /srv/kadath --readonly events tail --json --since=41 --limit=5")
        );
    }

    #[test]
    fn the_events_of_a_tracker_not_said_to_keep_a_journal_are_refused_before_bd_is_reached() {
        let asked = Read::Events {
            since: 0,
            limit: None,
        };

        let refused = handed(&kadath(false), &asked).unwrap_err().to_string();

        assert!(refused.contains("events_journal = true"), "{refused}");
    }
}
