//! A fixed, invented dataset that stands in for what `bd` and `herdr` print,
//! at three sizes, laid out so that any executable can be run against it.
//!
//! `docs/invented-dataset.md` says what each size holds and how to run
//! something on one. Every name, id and sentence here is made up.

mod beads;
mod chance;
mod seats;

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use beads::Tracker;
use chrono::{DateTime, Utc};
use serde_json::json;

/// The instant the dataset is read at. Every age, lease and deferral in it is
/// placed around this one.
pub const CLOCK: &str = "2026-06-01T12:00:00Z";

fn the_clock() -> DateTime<Utc> {
    CLOCK.parse().expect("the clock is an instant")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Size {
    Small,
    Typical,
    Large,
}

impl Size {
    pub const ALL: [Size; 3] = [Size::Small, Size::Typical, Size::Large];

    pub fn name(self) -> &'static str {
        match self {
            Size::Small => "small",
            Size::Typical => "typical",
            Size::Large => "large",
        }
    }

    fn holds(self) -> Holds {
        match self {
            Size::Small => Holds {
                projects: vec![Project::new("kadath", "kad", 40)],
                past: Past {
                    days: 21,
                    settled: 40,
                },
                agents: 2,
                woven: None,
            },
            Size::Typical => Holds {
                projects: vec![
                    Project::new("kadath", "kad", 4000),
                    Project::new("arkham", "ark", 1500),
                    Project::new("ferry", "fry", 500),
                ],
                past: MONTHS_OF_WORK,
                agents: 12,
                woven: None,
            },
            Size::Large => Holds {
                projects: vec![
                    Project::new("kadath", "kad", 8000),
                    Project::new("arkham", "ark", 5000),
                    Project::new("dunwich", "dun", 3000),
                    Project::new("innsmouth", "inn", 2000),
                    Project::new("ferry", "fry", 1500),
                    Project::new("ulthar", "ult", 500),
                ],
                past: MONTHS_OF_WORK,
                agents: 40,
                woven: Some(Woven {
                    across: 3,
                    deep: 10,
                }),
            },
        }
    }
}

struct Holds {
    projects: Vec<Project>,
    past: Past,
    agents: usize,
    woven: Option<Woven>,
}

/// The life a tracker has had: how far back its oldest bead goes, and how much
/// of that is over, in percent. The rest is what is in flight.
#[derive(Clone, Copy)]
struct Past {
    days: i64,
    settled: usize,
}

const MONTHS_OF_WORK: Past = Past {
    days: 300,
    settled: 88,
};

struct Project {
    name: &'static str,
    prefix: &'static str,
    beads: usize,
}

impl Project {
    fn new(name: &'static str, prefix: &'static str, beads: usize) -> Self {
        Self {
            name,
            prefix,
            beads,
        }
    }
}

/// A tree whose every row of beads waits on the whole of the row beneath it,
/// so the one bead at its foot is reached by `across` to the power of `deep`
/// ways down.
#[derive(Clone, Copy)]
struct Woven {
    across: usize,
    deep: usize,
}

/// One file of the dataset, at its path beneath the dataset's directory.
pub struct File {
    pub path: String,
    pub contents: Vec<u8>,
    executable: bool,
}

impl File {
    fn holding(path: impl Into<String>, contents: impl Into<Vec<u8>>) -> Self {
        Self {
            path: path.into(),
            contents: contents.into(),
            executable: false,
        }
    }

    fn running(path: &str, contents: &str) -> Self {
        Self {
            executable: true,
            ..Self::holding(path, contents)
        }
    }
}

/// What `bd` and `herdr` say at this size, and the config naming the projects,
/// for a dataset at `directory`. The directory is in the config and in what
/// herdr says, because a pane belongs to a project by where it is working.
pub fn data(size: Size, directory: &str) -> Vec<File> {
    let holds = size.holds();
    let mut trackers: Vec<Tracker> = holds
        .projects
        .iter()
        .map(|project| Tracker::grown(project.name, project.prefix, project.beads, holds.past))
        .collect();
    trackers[0].holds_what_is_out_of_the_ordinary();
    if let Some(woven) = holds.woven {
        trackers[0].holds_a_woven_tree(woven.across, woven.deep);
    }
    beads::wait_across_projects(&mut trackers);
    let agents = seats::seated(&mut trackers, holds.agents, directory);

    let mut files = vec![
        File::holding("clock", format!("{CLOCK}\n")),
        File::holding(
            "home/.config/beady-eye/config.toml",
            config(&holds.projects, directory),
        ),
        File::holding("herdr/pane.txt", include_str!("pane.txt")),
    ];
    files.extend(
        agents
            .into_iter()
            .map(|(path, said)| File::holding(format!("herdr/{path}"), said)),
    );
    for tracker in &trackers {
        let project = tracker.project;
        files.push(File::holding(
            format!("home/{project}/README"),
            "Invented.\n",
        ));
        files.extend(
            tracker
                .answers()
                .into_iter()
                .map(|(asked, said)| File::holding(format!("bd/{project}/{asked}"), said)),
        );
    }
    files
}

/// What runs an executable against the data: the script that starts it, and
/// the stand-ins it finds in place of the programs it would call.
fn programs() -> Vec<File> {
    vec![
        File::running("run", include_str!("run")),
        File::running("bin/bd", include_str!("../shims/bd")),
        File::running("bin/herdr", include_str!("../shims/herdr")),
        File::running("bin/direnv", include_str!("../shims/direnv")),
        File::running("bin/gh", include_str!("../shims/gh")),
    ]
}

/// Everything a dataset at `directory` holds.
pub fn files(size: Size, directory: &str) -> Vec<File> {
    let mut files = data(size, directory);
    files.extend(programs());
    files
}

/// Write the dataset at `size` into the empty `directory`, to be run once it
/// has been moved to `place`, an absolute path.
pub fn fill(size: Size, directory: &Path, place: &Path) -> io::Result<()> {
    let place = place
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the directory is not UTF-8"))?;
    for file in files(size, place) {
        let path = directory.join(&file.path);
        std::fs::create_dir_all(path.parent().expect("a file sits in a directory"))?;
        std::fs::write(&path, &file.contents)?;
        if file.executable {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(())
}

fn config(projects: &[Project], directory: &str) -> String {
    let mut config = String::new();
    for Project { name, prefix, .. } in projects {
        // TOML reads a JSON string as it stands.
        let path = json!(format!("{directory}/home/{name}"));
        config.push_str(&format!(
            "[[projects]]\nname = \"{name}\"\npath = {path}\nprefix = \"{prefix}\"\n\n"
        ));
    }
    config.push_str(BADGES);
    config
}

const BADGES: &str = r##"[[badges]]
key = "metadata.pull_request"
match = "(?<owner>[^/]+)/(?<repo>[^#]+)#(?<number>[0-9]+)"
render = "⇢ {repo} #{number}"
short = "⇢ #{number}"
link = "https://forge.invalid/{owner}/{repo}/pull/{number}"

[[badges]]
key = "metadata.stage"
match = "review"
render = "⏸ in review"
"##;
