//! The parts of a configuration `bdi` measures rather than being told: the
//! project the current directory sits in, where no config names one, and the
//! working trees git lists for each project a config does name.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::collect::run::{Env, FailureKind, Runner};
use crate::config::{Config, Project, Scope};

/// The single project `bdi` reads when no config file names one: the
/// repository the current directory sits in, on the ambient credential.
///
/// bd and git are asked where their own things are rather than walked for
/// here, so `BEADS_DIR`, a redirect or a worktree resolves the way it does
/// for any other command run in the same place.
///
/// Whether naming the project took a guess nothing else would admit to comes
/// back on the config's own `named_without_git`, because the guess is a fact
/// about the name and the config is what holds the name. It is clear for the
/// three git outcomes a reader can see for themselves, and clear where the
/// environment named the project, because neither is a guess.
pub fn from_the_current_directory(
    runner: &dyn Runner,
    cwd: &Path,
    name_from_the_environment: Option<&str>,
) -> anyhow::Result<Config> {
    let tracker = match runner.run("bd", &["where", "--json"], Some(cwd), &Env::new()) {
        Ok(said) => said,
        Err(failure) => {
            // bd that never ran has said nothing about this directory.
            if matches!(
                failure.kind,
                FailureKind::NotInstalled
                    | FailureKind::Unstartable
                    | FailureKind::InstalledUnstartable
            ) {
                return Err(failure.into());
            }
            anyhow::bail!("{} is not inside a beads project", cwd.display());
        }
    };

    // Read off the question git is always asked, because it is the one every
    // run reaches: a name in the environment means the remote is never asked
    // for, and a git that never ran would then go unnoticed.
    let toplevel = git(runner, cwd, &["rev-parse", "--show-toplevel"]);
    let git_never_ran = matches!(toplevel, Git::NeverRan);
    let repository = toplevel.line().map(PathBuf::from);
    // A directory in no repository has no worktrees or remotes to list, and
    // asking git for them is only a second way to hear that.
    let (worktrees, repo) = match &repository {
        Some(_) => (
            worktrees_of(runner, cwd),
            repository_gh_asks_about(runner, cwd),
        ),
        None => (Vec::new(), None),
    };
    let root = repository
        .or_else(|| the_tracked_tree_around(&tracker, cwd))
        .unwrap_or_else(|| cwd.to_path_buf());
    let named_in_the_environment = name_from_the_environment.filter(|name| !name.is_empty());
    let name = named_in_the_environment
        .map(str::to_string)
        .or_else(|| {
            git(runner, cwd, &["remote", "get-url", "origin"])
                .line()
                .map(|url| repository_name(&url))
        })
        .unwrap_or_else(|| directory_name(&root));

    Ok(Config {
        named_without_git: git_never_ran && named_in_the_environment.is_none(),
        ..Config::naming(vec![Project {
            name,
            path: root,
            database: None,
            user: None,
            server: None,
            on_dolt_server: false,
            address: None,
            environment_command: None,
            credential_command: None,
            prefix: None,
            poll: Default::default(),
            events_journal: false,
            serve: None,
            badges: Vec::new(),
            repo,
            worktrees,
        }])
    })
}

/// The config scoped to the project holding `cwd` — the directory `bdi` was
/// started in — or left whole where none does.
///
/// `Project::holds` is asked first, against the paths the config names. It
/// misses one case: a linked worktree placed outside the project's tree,
/// because the scope is settled before any project has been asked where it
/// is worked. So where nothing holds the directory, git is asked once, from
/// the directory itself, for the working trees of whatever repository it
/// sits in, and the directory's counterpart in each of them is tried instead
/// — each, because a config may name a project by its place in a linked
/// worktree rather than the main one. Nothing runs in any project's
/// directory.
pub fn scoped_to_the_directory(config: Config, runner: &dyn Runner, cwd: &Path) -> Config {
    let config = config.scoped_to_the_project_holding(cwd);
    if matches!(config.scope, Scope::Directory { .. }) {
        return config;
    }
    let counterparts = the_same_place_in_each(&worktrees_of(runner, cwd), cwd);
    config.scoped_to_the_project_holding_any_of(&counterparts)
}

/// The config a file spelled out, with each project's working trees filled
/// in from git — so a project a file names holds what the same project would
/// hold had discovery found it. A project naming no repository takes the one
/// gh would ask about from its checkout.
///
/// A project's path is wherever its config said, which may be a directory
/// inside the repository rather than the checkout itself. A linked worktree
/// is a second copy of the whole repository, so that directory has a
/// counterpart at the same place in each of them, and those counterparts are
/// the project — never the whole repository a subdirectory happens to sit in.
pub fn with_the_working_trees_git_lists(mut config: Config, runner: &dyn Runner) -> Config {
    let scope = config.scope.clone();
    for project in config
        .projects
        .iter_mut()
        .filter(|p| scope.reads(&p.name) && p.server.is_none())
    {
        let listed = worktrees_of(runner, &project.path);
        project.worktrees = the_same_place_in_each(&listed, &project.path);
        if project.repo.is_none() {
            project.repo = repository_gh_asks_about(runner, &project.path);
        }
    }
    config
}

/// The GitHub repository gh takes a command run in `cwd` to be about, as
/// `OWNER/REPO`, where it takes one. bd asks gh about a gate naming no
/// repository from the checkout, so this is the repository such a gate
/// waits in.
///
/// gh asks about the remote `gh repo set-default` marked, where one is
/// marked, and reads the last mark git lists for a remote, which is the
/// checkout's own where it sets one. Otherwise it ranks the remotes `upstream`, `github`, `origin` and
/// then the rest, and asks about the first, which is all it does when it
/// cannot prompt. A remote counts where its fetch URL or, failing that, its
/// push URL names a host and a repository.
///
/// gh passes over a remote on a host it is not signed in to, and bdi knows
/// only github.com to be one of those. So where the remote gh would ask about
/// is on any other host, the checkout names no repository here rather than
/// one gh may not have asked about.
fn repository_gh_asks_about(runner: &dyn Runner, cwd: &Path) -> Option<String> {
    let listed = git(runner, cwd, &["remote", "-v"]).line()?;
    let mut remotes = remotes_gh_reads(&listed);
    remotes.sort_by_key(|remote| std::cmp::Reverse(gh_rank(&remote.name)));
    let marked = git(
        runner,
        cwd,
        &["config", "--get-regexp", r"^remote\..*\.gh-resolved$"],
    )
    .line()
    .unwrap_or_default();
    let mark_on = |name: &str| {
        marked.lines().rev().find_map(|line| {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            let marked_name = key.strip_prefix("remote.")?.strip_suffix(".gh-resolved")?;
            (marked_name == name).then(|| value.trim())
        })
    };
    let (asked_about, repo) = remotes
        .iter()
        .find_map(|remote| match mark_on(&remote.name) {
            Some("base") => Some((remote, Some(remote.repo.clone()))),
            Some(named) if !named.is_empty() => Some((remote, named_by_set_default(named))),
            _ => None,
        })
        .or_else(|| {
            let first = remotes.first()?;
            Some((first, Some(first.repo.clone())))
        })?;
    repo.filter(|_| is_github(&asked_about.host))
}

/// The repository a remote's `gh-resolved` names other than as `base`.
/// gh reads it as `OWNER/REPO` or `HOST/OWNER/REPO`, takes the name as
/// written, and asks on the remote's own host whatever host it names.
fn named_by_set_default(named: &str) -> Option<String> {
    match named.split('/').collect::<Vec<_>>()[..] {
        [owner, name] | [_, owner, name] if !owner.is_empty() && !name.is_empty() => {
            Some(format!("{owner}/{name}"))
        }
        _ => None,
    }
}

/// A remote git lists, the host it is on and the repository it names there.
struct Remote {
    name: String,
    host: String,
    repo: String,
}

/// Each remote in `git remote -v`'s answer that names a host and a
/// repository, in the order git lists them.
fn remotes_gh_reads(listed: &str) -> Vec<Remote> {
    let mut urls: Vec<(&str, Option<&str>, Option<&str>)> = Vec::new();
    for line in listed.lines() {
        let Some((name, rest)) = line.split_once('\t') else {
            continue;
        };
        let Some((url, direction)) = rest.rsplit_once(' ') else {
            continue;
        };
        let at = match urls.iter().position(|(listed, ..)| *listed == name) {
            Some(at) => at,
            None => {
                urls.push((name, None, None));
                urls.len() - 1
            }
        };
        match direction {
            "(fetch)" => urls[at].1 = Some(url),
            "(push)" => urls[at].2 = Some(url),
            _ => {}
        }
    }
    urls.into_iter()
        .filter_map(|(name, fetch, push)| {
            let (host, repo) = fetch
                .and_then(repository_at)
                .or_else(|| push.and_then(repository_at))?;
            Some(Remote {
                name: name.to_string(),
                host,
                repo,
            })
        })
        .collect()
}

/// How far ahead of the others gh puts a remote of this name.
fn gh_rank(name: &str) -> u8 {
    match name.to_ascii_lowercase().as_str() {
        "upstream" => 3,
        "github" => 2,
        "origin" => 1,
        _ => 0,
    }
}

/// The host a remote URL is on and the repository it names there, as
/// `OWNER/REPO`: `git@github.com:owner/name.git`,
/// `https://github.com/owner/name` or `ssh://git@github.com/owner/name.git`,
/// with any query or fragment left off.
fn repository_at(url: &str) -> Option<(String, String)> {
    let (authority, path) = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?,
        None => url
            .split_once(':')
            .filter(|(host, _)| !host.contains('/'))?,
    };
    let host = authority.rsplit('@').next()?;
    let host = host.split(':').next()?.to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let path = path.split(['?', '#']).next()?;
    Some((host, owner_and_name(path.trim_matches('/'))?))
}

/// Whether gh takes `host` for github.com, as it takes any host under it,
/// such as `www.github.com`.
fn is_github(host: &str) -> bool {
    host == GITHUB || host.ends_with(&format!(".{GITHUB}"))
}

/// `path` as `OWNER/REPO`, where it is an owner and a name with nothing
/// either side, the name with any `.git` taken off.
fn owner_and_name(path: &str) -> Option<String> {
    match path.split('/').collect::<Vec<_>>()[..] {
        [owner, name] => {
            let name = name.strip_suffix(".git").unwrap_or(name);
            (!owner.is_empty() && !name.is_empty()).then(|| format!("{owner}/{name}"))
        }
        _ => None,
    }
}

/// The host gh knows as GitHub.
const GITHUB: &str = "github.com";

/// Where `path` sits again in each of the working trees listed, given one of
/// them holds it. Nothing, where none does: git listed no working trees, or
/// listed the ones of some other repository, and the project is left holding
/// the path it was configured with.
///
/// A worktree added inside the checkout is held by both, so the one the path
/// is really in is the deepest — the tie `Project::holds` breaks the same
/// way — which is the one leaving the shortest remainder.
fn the_same_place_in_each(working_trees: &[PathBuf], path: &Path) -> Vec<PathBuf> {
    let Some(within) = working_trees
        .iter()
        .filter_map(|tree| path.strip_prefix(tree).ok())
        .min_by_key(|within| within.components().count())
    else {
        return Vec::new();
    };
    working_trees.iter().map(|tree| tree.join(within)).collect()
}

/// Every working tree of the repository the directory sits in, as
/// `git worktree list` reports them, and empty where git reports none.
///
/// A seat that works in its own worktree leaves its siblings' panes in
/// directories under neither each other nor the checkout, so a project's
/// territory is all of its working trees rather than only the one bdi was
/// run from. Each porcelain record opens with the directory and continues
/// with the commit and the branch, which name no directory at all.
fn worktrees_of(runner: &dyn Runner, cwd: &Path) -> Vec<PathBuf> {
    let Some(listed) = git(runner, cwd, &["worktree", "list", "--porcelain"]).line() else {
        return Vec::new();
    };
    listed
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(PathBuf::from)
        .collect()
}

/// Where bd keeps the beads it answered about, as `bd where` reports it.
#[derive(Deserialize)]
struct Workspace {
    path: PathBuf,
}

/// What beads calls its workspace when it makes one inside the work it
/// tracks. A workspace under any other name was named outright rather than
/// found, so the tree it belongs to is not above it.
const WORKSPACE: &str = ".beads";

/// The tree the workspace bd found sits at the top of, where the reader is
/// working somewhere inside it.
///
/// This is what a project is rooted at when git cannot say where the
/// repository starts. The directory `bdi` was started in is not the project
/// — it is wherever the reader happened to stand — and a project rooted
/// there is named after that directory and holds no seat working outside it.
///
/// The tracker is what a run with no config draws, so the project is the
/// tree that tracker belongs to — including where a redirect put it above
/// the reader, since those are still the beads being drawn and the panes
/// working on them are still working on them. Rooting narrower than the
/// tracker is the defect this fixes: beads on the screen and no seat against
/// any of them.
///
/// Two things have to hold, because `BEADS_DIR` and bd's redirects reach a
/// tracker from anywhere and bd's answer says where the beads are rather
/// than where the work is. The workspace has to be one beads made inside a
/// tree, which is what its name says: a tracker named outright is not inside
/// the work it tracks, so the directory above it is one the two happen to
/// share — `/srv/shared-beads` read from `/srv/project` would otherwise make
/// the project `/srv`, and every sibling of the reader's own would be in it.
/// And the tree has to be above the reader, since a project rooted off to
/// one side would hold nothing they are working in at all.
///
/// Neither holding leaves the directory they were started in, which is what
/// they had before any of this.
///
/// bd may spell the tree through a symlink, while `cwd` is the directory the
/// operating system says bdi is in, which is the real one. So the tree is
/// resolved before `cwd` is tested against it, and comes back resolved, as
/// git's own answer does. A tree that does not resolve is taken as spelled.
fn the_tracked_tree_around(said: &str, cwd: &Path) -> Option<PathBuf> {
    let workspace: Workspace = serde_json::from_str(said).ok()?;
    if workspace.path.file_name() != Some(OsStr::new(WORKSPACE)) {
        return None;
    }
    let tree = workspace.path.parent()?;
    let tree = tree.canonicalize().unwrap_or_else(|_| tree.to_path_buf());
    cwd.starts_with(&tree).then_some(tree)
}

/// One line of git's answer, or which kind of nothing git had to give.
///
/// Three of the four outcomes are one state here, because they are one state
/// to a reader: a directory in no repository, a repository with no `origin`,
/// and a git that ran and failed are each something they can see for
/// themselves. The fourth is not, so it is the one kept apart — the same
/// split `from_the_current_directory` makes for bd above, on the same three
/// kinds of failure.
enum Git {
    /// git ran and answered with one line.
    Said(String),
    /// git ran and had nothing to say.
    SaidNothing,
    /// git could not be run at all: nothing is installed under that name, or
    /// what is could not be started.
    NeverRan,
}

impl Git {
    /// The line, where there is one — for a caller with nothing different to
    /// do about a git that never ran.
    fn line(self) -> Option<String> {
        match self {
            Git::Said(line) => Some(line),
            Git::SaidNothing | Git::NeverRan => None,
        }
    }
}

/// What git said to one question, asked where bdi was run.
fn git(runner: &dyn Runner, cwd: &Path, args: &[&str]) -> Git {
    let said = match runner.run("git", args, Some(cwd), &Env::new()) {
        Ok(said) => said,
        Err(failure)
            if matches!(
                failure.kind,
                FailureKind::NotInstalled
                    | FailureKind::Unstartable
                    | FailureKind::InstalledUnstartable
            ) =>
        {
            return Git::NeverRan;
        }
        Err(_) => return Git::SaidNothing,
    };
    match said.trim() {
        "" => Git::SaidNothing,
        line => Git::Said(line.to_string()),
    }
}

/// The repository a remote URL names, in any of the spellings git accepts:
/// `git@host:owner/name.git`, `https://host/owner/name`, `/srv/git/name.git`.
fn repository_name(url: &str) -> String {
    let named = url.trim_end_matches('/');
    let named = named.rsplit(['/', ':']).next().unwrap_or(named);
    named.trim_end_matches(".git").to_string()
}

/// What a directory is called, or its whole path where it is called nothing.
fn directory_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::run::testing::FakeRunner;
    use crate::collect::run::{RealRunner, RunFailure};
    use crate::collect::worktree::testing::{a_scratch_directory, git_in};
    use crate::config::{Roots, Tui};

    /// A repository beads tracks, as bd and git answer for it. The remote and
    /// the directory disagree deliberately, so a test can tell which was read.
    fn a_tracked_repository() -> FakeRunner {
        FakeRunner::default()
            .with(REMOTES, "")
            .with("bd where --json", r#"{"path":"/srv/work/dunwich/.beads"}"#)
            .with("git rev-parse --show-toplevel", "/srv/work/dunwich\n")
            .with(
                "git remote get-url origin",
                "git@github.com:pilot/ground-station.git\n",
            )
            .with("git worktree list --porcelain", ONE_CHECKOUT)
    }

    /// `git worktree list --porcelain` for a repository nobody has added a
    /// worktree to: the checkout itself, and nothing else.
    const ONE_CHECKOUT: &str = "\
worktree /srv/work/dunwich
HEAD 4d3c1f0e9b8a7c6d5e4f3a2b1c0d9e8f7a6b5c4d
branch refs/heads/main
";

    /// The same, for a repository worked in the way this one is: a checkout
    /// and a worktree per seat, each somewhere else entirely.
    const A_WORKTREE_PER_SEAT: &str = "\
worktree /srv/work/dunwich
HEAD 4d3c1f0e9b8a7c6d5e4f3a2b1c0d9e8f7a6b5c4d
branch refs/heads/main

worktree /tmp/seat-a/wt
HEAD 1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b
detached

worktree /tmp/seat-b/wt
HEAD 9f8e7d6c5b4a39281706f5e4d3c2b1a09f8e7d6c
detached
";

    fn no_such_repository() -> RunFailure {
        RunFailure {
            kind: FailureKind::Unavailable,
            program: "git".to_string(),
            detail: "git exited 128 for a reason bdi cannot place".to_string(),
            unreadable: None,
            ran: None,
        }
    }

    #[test]
    fn the_repository_the_directory_sits_in_becomes_the_one_project() {
        let cfg = from_the_current_directory(
            &a_tracked_repository(),
            Path::new("/srv/work/dunwich/src"),
            None,
        )
        .expect("the repository is a project");

        assert_eq!(
            cfg.projects,
            vec![Project {
                name: "ground-station".to_string(),
                path: PathBuf::from("/srv/work/dunwich"),
                database: None,
                user: None,
                server: None,
                on_dolt_server: false,
                address: None,
                environment_command: None,
                credential_command: None,
                prefix: None,
                poll: Default::default(),
                events_journal: false,
                serve: None,
                badges: Vec::new(),
                repo: None,
                worktrees: vec![PathBuf::from("/srv/work/dunwich")],
            }]
        );
    }

    /// The bug this fixes: a seat works in its own worktree, its siblings
    /// work in theirs, and the panes are in none of the directories bdi was
    /// run from. All of them are the project.
    #[test]
    fn every_worktree_of_the_repository_belongs_to_the_project() {
        let runner =
            a_tracked_repository().with("git worktree list --porcelain", A_WORKTREE_PER_SEAT);

        let cfg = from_the_current_directory(&runner, Path::new("/tmp/seat-a/wt"), None)
            .expect("the repository is a project");

        assert_eq!(
            cfg.projects[0].worktrees,
            vec![
                PathBuf::from("/srv/work/dunwich"),
                PathBuf::from("/tmp/seat-a/wt"),
                PathBuf::from("/tmp/seat-b/wt"),
            ]
        );
    }

    /// Degrade, never disappear: git that answers nothing leaves the project
    /// holding the one directory it was found in.
    #[test]
    fn a_repository_git_lists_no_worktrees_for_still_holds_its_own_path() {
        let runner = FakeRunner::default()
            .with(REMOTES, "")
            .with("bd where --json", r#"{"path":"/srv/work/dunwich/.beads"}"#)
            .with("git rev-parse --show-toplevel", "/srv/work/dunwich\n")
            .with(
                "git remote get-url origin",
                "git@github.com:pilot/ground-station.git\n",
            )
            .failing("git worktree list --porcelain", no_such_repository());

        let cfg = from_the_current_directory(&runner, Path::new("/srv/work/dunwich"), None)
            .expect("the repository is a project");

        assert!(cfg.projects[0].worktrees.is_empty());
        assert!(
            cfg.projects[0]
                .holds(Path::new("/srv/work/dunwich/src"))
                .is_some(),
            "a project git listed no worktrees for holds nothing at all"
        );
    }

    /// A config file naming one project, in the repository the fake answers
    /// for.
    const ONE_CONFIGURED_PROJECT: &str = r#"
[[projects]]
name = "dunwich"
path = "/srv/work/dunwich"
"#;

    /// A config naming a directory inside the repository rather than the
    /// checkout itself.
    const A_PROJECT_IN_A_SUBDIRECTORY: &str = r#"
[[projects]]
name = "dish"
path = "/srv/work/dunwich/crates/dish"
"#;

    /// Two, each in its own repository, so a test can see which directory
    /// each question was asked in.
    const TWO_CONFIGURED_PROJECTS: &str = r#"
[[projects]]
name = "dunwich"
path = "/srv/work/dunwich"
credential_command = "secret-tool lookup tracker dunwich"

[[projects]]
name = "harbour"
path = "/srv/work/harbour"
credential_command = "secret-tool lookup tracker harbour"
"#;

    /// A project configured as a directory inside its repository, and `bdi`
    /// started at that place in a linked worktree cut somewhere else: the
    /// config's path holds nothing of it, and the counterpart in the main
    /// working tree is what the project holds.
    #[test]
    fn a_linked_worktree_of_a_project_inside_the_repository_is_that_project() {
        let runner = FakeRunner::default()
            .with(REMOTES, "")
            .with("git worktree list --porcelain", A_WORKTREE_PER_SEAT);

        let cfg = scoped_to_the_directory(
            Config::from_toml(A_PROJECT_IN_A_SUBDIRECTORY).expect("the config parses"),
            &runner,
            Path::new("/tmp/seat-a/wt/crates/dish/src"),
        );

        assert_eq!(
            cfg.scope,
            Scope::Directory {
                project: "dish".to_string(),
                widened: Vec::new(),
            }
        );
        assert_eq!(
            runner.call("git worktree list --porcelain").cwd,
            Some(PathBuf::from("/tmp/seat-a/wt/crates/dish/src")),
            "git is asked once, from the directory bdi was started in"
        );
    }

    /// A directory a configured project holds outright needs no git: the
    /// config alone answers, and the one call is spent only where nothing
    /// holds the directory. A runner with nothing staged fails the test on
    /// any call at all.
    #[test]
    fn a_directory_a_project_holds_is_read_without_asking_git() {
        let runner = FakeRunner::default().with(REMOTES, "");

        let cfg = scoped_to_the_directory(
            Config::from_toml(TWO_CONFIGURED_PROJECTS).expect("the config parses"),
            &runner,
            Path::new("/srv/work/harbour/src"),
        );

        assert_eq!(
            cfg.scope,
            Scope::Directory {
                project: "harbour".to_string(),
                widened: Vec::new(),
            }
        );
        assert!(runner.calls().is_empty());
    }

    /// A config may name a project by its place in a linked worktree rather
    /// than in the main one, and `bdi` may be started at that place in a
    /// third. Every working tree git lists holds the same place, so the
    /// counterpart in each is tried, not only the main tree's.
    #[test]
    fn a_project_configured_in_one_linked_worktree_holds_the_same_place_in_another() {
        let runner = FakeRunner::default()
            .with(REMOTES, "")
            .with("git worktree list --porcelain", A_WORKTREE_PER_SEAT);

        let cfg = scoped_to_the_directory(
            Config::from_toml(
                r#"
[[projects]]
name = "dish"
path = "/tmp/seat-b/wt/crates/dish"
"#,
            )
            .expect("the config parses"),
            &runner,
            Path::new("/tmp/seat-a/wt/crates/dish/src"),
        );

        assert_eq!(
            cfg.scope,
            Scope::Directory {
                project: "dish".to_string(),
                widened: Vec::new(),
            }
        );
    }

    /// A directory in a repository no configured project is in — a linked
    /// worktree of something else, or a repository nobody configured —
    /// leaves the config whole, and the sibling directory at the same place
    /// in the listing is not taken for a project either.
    #[test]
    fn a_working_tree_of_no_configured_project_leaves_every_project_read() {
        let runner = FakeRunner::default()
            .with(REMOTES, "")
            .with("git worktree list --porcelain", A_WORKTREE_PER_SEAT);

        let cfg = scoped_to_the_directory(
            Config::from_toml(TWO_CONFIGURED_PROJECTS).expect("the config parses"),
            &runner,
            Path::new("/home/elsewhere/notes"),
        );

        assert_eq!(cfg.scope, Scope::Everything);
    }

    /// The bug: a project a config file names holds only the path the file
    /// spelled out, so a seat working in a linked worktree sits under nothing
    /// bdi knows about — exactly what discovery was fixed for.
    #[test]
    fn a_configured_project_holds_every_working_tree_git_lists() {
        let runner = FakeRunner::default()
            .with(REMOTES, "")
            .with("git worktree list --porcelain", A_WORKTREE_PER_SEAT);

        let cfg = with_the_working_trees_git_lists(
            Config::from_toml(ONE_CONFIGURED_PROJECT).expect("the config parses"),
            &runner,
        );

        assert_eq!(
            cfg.projects[0].worktrees,
            vec![
                PathBuf::from("/srv/work/dunwich"),
                PathBuf::from("/tmp/seat-a/wt"),
                PathBuf::from("/tmp/seat-b/wt"),
            ]
        );
        assert!(
            cfg.projects[0]
                .holds(Path::new("/tmp/seat-a/wt/src"))
                .is_some(),
            "a seat in a linked worktree is working in the project"
        );
    }

    /// git answers for the directory it runs in, so each project is asked
    /// where it sits rather than wherever bdi was started.
    #[test]
    fn each_configured_project_is_asked_from_its_own_path() {
        let runner = FakeRunner::default()
            .with(REMOTES, "")
            .with("git worktree list --porcelain", ONE_CHECKOUT);

        with_the_working_trees_git_lists(
            Config::from_toml(TWO_CONFIGURED_PROJECTS).expect("the config parses"),
            &runner,
        );

        let asked: Vec<Option<PathBuf>> = runner
            .calls()
            .into_iter()
            .filter(|call| call.argv == "git worktree list --porcelain")
            .map(|call| call.cwd)
            .collect();
        assert_eq!(
            asked,
            vec![
                Some(PathBuf::from("/srv/work/dunwich")),
                Some(PathBuf::from("/srv/work/harbour")),
            ]
        );
    }

    /// A config naming a directory inside the repository means that
    /// directory, not the repository around it: the seat working on it in a
    /// sibling worktree is in the project, and the sibling directory nobody
    /// configured is not.
    #[test]
    fn a_project_inside_the_repository_is_that_place_in_each_working_tree() {
        let runner = FakeRunner::default()
            .with(REMOTES, "")
            .with("git worktree list --porcelain", A_WORKTREE_PER_SEAT);

        let cfg = with_the_working_trees_git_lists(
            Config::from_toml(A_PROJECT_IN_A_SUBDIRECTORY).expect("the config parses"),
            &runner,
        );

        assert_eq!(
            cfg.projects[0].worktrees,
            vec![
                PathBuf::from("/srv/work/dunwich/crates/dish"),
                PathBuf::from("/tmp/seat-a/wt/crates/dish"),
                PathBuf::from("/tmp/seat-b/wt/crates/dish"),
            ]
        );
        assert!(
            cfg.projects[0]
                .holds(Path::new("/srv/work/dunwich/docs"))
                .is_none(),
            "a project configured as one directory annexed the repository around it"
        );
    }

    /// Degrade, never disappear: a configured path git will not answer for
    /// still holds itself, and says nothing alarming about it.
    #[test]
    fn a_configured_path_that_is_no_repository_still_holds_itself() {
        let runner = FakeRunner::default()
            .with(REMOTES, "")
            .failing("git worktree list --porcelain", no_such_repository());

        let cfg = with_the_working_trees_git_lists(
            Config::from_toml(ONE_CONFIGURED_PROJECT).expect("the config parses"),
            &runner,
        );

        assert!(cfg.projects[0].worktrees.is_empty());
        assert!(
            cfg.projects[0]
                .holds(Path::new("/srv/work/dunwich/src"))
                .is_some(),
            "a project in no repository holds nothing at all"
        );
    }

    /// The parse is worth only what git actually prints, so this one builds a
    /// repository and a linked worktree and reads git's own answer through
    /// the runner that really runs it.
    ///
    /// It reads from the *linked* worktree, because that is the seat that saw
    /// nothing: a worktree that cannot name the checkout it came from staffs
    /// no row in it.
    #[test]
    fn a_worktree_lists_the_checkout_it_was_added_from_and_itself() {
        let scratch = a_scratch_directory("worktree-listing");
        let checkout = scratch.join("checkout");
        std::fs::create_dir_all(&checkout).expect("the directory is ours to make");
        git_in(&checkout, &["init"]);
        git_in(&checkout, &["commit", "--allow-empty", "-m", "root"]);

        let linked = scratch.join("seat/wt");
        git_in(
            &checkout,
            &["worktree", "add", "--detach", &linked.display().to_string()],
        );

        assert_eq!(
            worktrees_of(&RealRunner, &linked),
            vec![checkout, linked],
            "git did not list both working trees the way the parse expects"
        );

        std::fs::remove_dir_all(&scratch).expect("the directory is ours to remove");
    }

    /// git answers with the real directory, so a config naming the same
    /// checkout through a symlink is in none of the working trees git listed.
    /// Nothing of git's answer is taken for it, and the project is left
    /// holding the path it was configured with — the seats working through
    /// that spelling still join, and no other repository's trees are annexed.
    #[test]
    fn a_path_in_none_of_the_working_trees_git_listed_holds_only_itself() {
        let spelled = Path::new("/srv/links/dunwich");
        let runner = FakeRunner::default()
            .with(REMOTES, "")
            .with("git worktree list --porcelain", ONE_CHECKOUT);

        let cfg = with_the_working_trees_git_lists(
            Config::from_toml(&format!(
                "[[projects]]\nname = \"dunwich\"\npath = \"{}\"\n",
                spelled.display()
            ))
            .expect("the config parses"),
            &runner,
        );

        assert!(
            cfg.projects[0].worktrees.is_empty(),
            "a listing holding none of the project's paths was taken for it: {:?}",
            cfg.projects[0].worktrees
        );
        assert!(
            cfg.projects[0].holds(&spelled.join("src")).is_some(),
            "the project stopped holding the path it was configured with"
        );
    }

    /// The listing is asked for where bdi was run, because a worktree only
    /// knows its siblings from inside the repository.
    #[test]
    fn the_worktrees_are_listed_from_where_bdi_was_run() {
        let runner = a_tracked_repository();

        from_the_current_directory(&runner, Path::new("/srv/work/dunwich/src"), None)
            .expect("the repository is a project");

        assert_eq!(
            runner.call("git worktree list --porcelain").cwd,
            Some(PathBuf::from("/srv/work/dunwich/src"))
        );
    }

    #[test]
    fn a_synthesised_project_gets_every_other_default() {
        let cfg = from_the_current_directory(
            &a_tracked_repository(),
            Path::new("/srv/work/dunwich"),
            None,
        )
        .expect("the repository is a project");

        assert_eq!(cfg.roots, Roots::default());
        assert!(cfg.badges.is_empty());
        assert_eq!(cfg.anomalies.stale_claim_days, 30);
        assert_eq!(cfg.join.pane_key, "agent_pane");
        assert_eq!(cfg.tui, Tui::default());
    }

    #[test]
    fn the_environment_names_the_project_ahead_of_git() {
        let cfg = from_the_current_directory(
            &a_tracked_repository(),
            Path::new("/srv/work/dunwich"),
            Some("arkham"),
        )
        .expect("the repository is a project");

        assert_eq!(cfg.projects[0].name, "arkham");
    }

    #[test]
    fn an_empty_name_in_the_environment_is_no_name_at_all() {
        let cfg = from_the_current_directory(
            &a_tracked_repository(),
            Path::new("/srv/work/dunwich"),
            Some(""),
        )
        .expect("the repository is a project");

        assert_eq!(cfg.projects[0].name, "ground-station");
    }

    #[test]
    fn every_spelling_of_a_remote_names_the_same_project() {
        for url in [
            "git@github.com:pilot/ground-station.git",
            "https://github.com/pilot/ground-station.git",
            "https://github.com/pilot/ground-station",
            "ssh://git@host/~pilot/ground-station.git/",
            "/srv/git/ground-station.git",
        ] {
            let runner = FakeRunner::default()
                .with(REMOTES, "")
                .with("bd where --json", r#"{"path":"/srv/work/dunwich/.beads"}"#)
                .with("git rev-parse --show-toplevel", "/srv/work/dunwich\n")
                .with("git worktree list --porcelain", ONE_CHECKOUT)
                .with("git remote get-url origin", &format!("{url}\n"));

            let cfg = from_the_current_directory(&runner, Path::new("/srv/work/dunwich"), None)
                .expect("the repository is a project");

            assert_eq!(cfg.projects[0].name, "ground-station", "from {url}");
        }
    }

    /// git that is not installed, which is how a machine that has never had
    /// one answers every question about a repository.
    fn no_git() -> RunFailure {
        RunFailure::not_installed("git", "No such file or directory (os error 2)")
    }

    /// What `bd where --json` says, as bd writes it: the workspace, the
    /// database inside it, and the schema that database is at.
    const THE_TRACKER_AT_DUNWICH: &str = r#"{
  "database_path": "/srv/work/dunwich/.beads/dolt",
  "path": "/srv/work/dunwich/.beads",
  "schema_version": 1
}"#;

    /// A tree beads tracks on a machine with no git, so nothing can say
    /// where the repository starts.
    fn a_tracked_tree_with_no_git() -> FakeRunner {
        FakeRunner::default()
            .with(REMOTES, "")
            .with("bd where --json", THE_TRACKER_AT_DUNWICH)
            .failing("git rev-parse --show-toplevel", no_git())
            .failing("git remote get-url origin", no_git())
    }

    /// The directory the reader was standing in is not the project. bd was
    /// asked where the tracker is before anything else was asked at all, and
    /// a tracker sits at the root of the work it tracks.
    #[test]
    fn a_project_no_git_can_root_is_rooted_at_the_tracker_above_the_reader() {
        let cfg = from_the_current_directory(
            &a_tracked_tree_with_no_git(),
            Path::new("/srv/work/dunwich/src"),
            None,
        )
        .expect("the tree bd tracks is a project");

        assert_eq!(cfg.projects[0].path, PathBuf::from("/srv/work/dunwich"));
    }

    /// What a root taken from the reader costs: `Project::holds` is what
    /// places a pane, so a project rooted where one reader happened to stand
    /// holds no seat working anywhere else in the same tree, and every one of
    /// them reads as unstaffed.
    #[test]
    fn a_project_rooted_at_its_tracker_holds_the_seats_working_elsewhere_in_it() {
        let cfg = from_the_current_directory(
            &a_tracked_tree_with_no_git(),
            Path::new("/srv/work/dunwich/src"),
            None,
        )
        .expect("the tree bd tracks is a project");

        assert!(
            cfg.projects[0]
                .holds(Path::new("/srv/work/dunwich/docs"))
                .is_some(),
            "a seat working elsewhere in the tracked tree is in no project"
        );
    }

    /// The name is read off the root, so the root is what settles it: two
    /// readers of one tracker standing in different directories are looking
    /// at one project under one name, rather than at `dunwich` and `src`.
    #[test]
    fn a_project_no_git_can_name_is_named_after_the_tracker_not_the_reader() {
        for standing_in in [
            "/srv/work/dunwich",
            "/srv/work/dunwich/src",
            "/srv/work/dunwich/crates/dish",
        ] {
            let cfg = from_the_current_directory(
                &a_tracked_tree_with_no_git(),
                Path::new(standing_in),
                None,
            )
            .expect("the tree bd tracks is a project");

            assert_eq!(cfg.projects[0].name, "dunwich", "standing in {standing_in}");
        }
    }

    /// The half of that name a reader cannot see for themselves. It is the
    /// tree's rather than the repository's, and the only thing that knows so
    /// is the call that came back saying git never ran.
    #[test]
    fn a_machine_with_no_git_says_the_name_it_gave_the_project_is_a_guess() {
        let discovered = from_the_current_directory(
            &a_tracked_tree_with_no_git(),
            Path::new("/srv/work/dunwich/src"),
            None,
        )
        .expect("the tree bd tracks is a project");

        assert!(discovered.named_without_git);
    }

    /// A repository with no `origin` is the documented answer and says
    /// nothing. git ran, and a reader can see for themselves that their
    /// repository has no remote — a warning here is the one they learn to
    /// ignore, and every warning beside it goes with it.
    #[test]
    fn a_repository_with_no_origin_is_named_after_its_directory_and_says_nothing() {
        let runner = FakeRunner::default()
            .with(REMOTES, "")
            .with("bd where --json", THE_TRACKER_AT_DUNWICH)
            .with("git rev-parse --show-toplevel", "/srv/work/dunwich\n")
            .with("git worktree list --porcelain", ONE_CHECKOUT)
            .failing("git remote get-url origin", no_such_repository());

        let discovered = from_the_current_directory(&runner, Path::new("/srv/work/dunwich"), None)
            .expect("the repository is a project");

        assert_eq!(discovered.projects[0].name, "dunwich");
        assert!(!discovered.named_without_git);
    }

    /// The other outcome git that ran can have: a directory in no repository
    /// at all. The reader knows where they are standing, so this is silent
    /// too, and the name is the directory's for a reason they can see.
    #[test]
    fn a_directory_in_no_repository_is_named_after_itself_and_says_nothing() {
        let runner = FakeRunner::default()
            .with(REMOTES, "")
            .with("bd where --json", r#"{"path":"/srv/beads/.beads"}"#)
            .failing("git rev-parse --show-toplevel", no_such_repository())
            .failing("git remote get-url origin", no_such_repository());

        let discovered = from_the_current_directory(&runner, Path::new("/srv/loose"), None)
            .expect("the directory is a project");

        assert_eq!(discovered.projects[0].name, "loose");
        assert!(!discovered.named_without_git);
    }

    /// `BDI_PROJECT` is a name rather than a guess, so a machine with no git
    /// and a name in its environment has nothing to be told about.
    #[test]
    fn a_project_the_environment_names_is_no_guess_on_a_machine_with_no_git() {
        let discovered = from_the_current_directory(
            &a_tracked_tree_with_no_git(),
            Path::new("/srv/work/dunwich/src"),
            Some("arkham"),
        )
        .expect("the tree bd tracks is a project");

        assert_eq!(discovered.projects[0].name, "arkham");
        assert!(!discovered.named_without_git);
    }

    /// An empty `BDI_PROJECT` is no name at all — here as everywhere else —
    /// so it leaves the name a guess rather than settling it. The name and
    /// what is said about it are read off the same test, because a
    /// fall-through reordered so they disagree is the whole failure.
    #[test]
    fn an_empty_name_in_the_environment_leaves_the_name_a_guess() {
        let discovered = from_the_current_directory(
            &a_tracked_tree_with_no_git(),
            Path::new("/srv/work/dunwich/src"),
            Some(""),
        )
        .expect("the tree bd tracks is a project");

        assert_eq!(discovered.projects[0].name, "dunwich");
        assert!(discovered.named_without_git);
    }

    /// A tracker named outright is not inside the work it tracks, so the
    /// directory above it is one the two happen to share rather than a root.
    /// `BEADS_DIR` pointing at `/srv/shared-beads` from `/srv/project` would
    /// otherwise make the project `/srv`, taking in every sibling of the
    /// reader's own and every pane working in one.
    #[test]
    fn a_tracker_beside_the_reader_rather_than_above_them_is_no_root() {
        let runner = FakeRunner::default()
            .with(REMOTES, "")
            .with("bd where --json", r#"{"path":"/srv/shared-beads"}"#)
            .failing("git rev-parse --show-toplevel", no_git())
            .failing("git remote get-url origin", no_git());

        let cfg = from_the_current_directory(&runner, Path::new("/srv/project"), None)
            .expect("the directory is a project");

        assert_eq!(cfg.projects[0].path, PathBuf::from("/srv/project"));
        assert_eq!(cfg.projects[0].name, "project");
    }

    /// A reader who put a tracker in their home directory said their home
    /// directory is the project, and it is read as one. That is the answer
    /// git already gives for a repository opened there, and a rule refusing
    /// it on this half of the function alone is one the reader could not
    /// predict from the other half.
    #[test]
    fn a_tracker_far_above_the_reader_is_still_the_root() {
        let runner = FakeRunner::default()
            .with(REMOTES, "")
            .with("bd where --json", r#"{"path":"/home/pilot/.beads"}"#)
            .failing("git rev-parse --show-toplevel", no_git())
            .failing("git remote get-url origin", no_git());

        let cfg = from_the_current_directory(&runner, Path::new("/home/pilot/work/dunwich"), None)
            .expect("the tree bd tracks is a project");

        assert_eq!(cfg.projects[0].path, PathBuf::from("/home/pilot"));
    }

    /// bd and bdi can spell one directory two ways: bd answers with the path
    /// it was handed or walked, which may run through a symlink, while the
    /// directory bdi was started in is the real one. macOS reaches every
    /// temporary directory through `/var`, a link to `/private/var`, so
    /// there the two never agree. They are the same tree, and it is the root.
    #[test]
    fn a_tracker_bd_names_through_a_symlink_roots_them_at_the_tree_it_belongs_to() {
        let scratch = a_scratch_directory("tracker-through-a-symlink");
        let tree = scratch.join("dunwich");
        let standing_in = tree.join("crates/dish");
        std::fs::create_dir_all(&standing_in).expect("the directory is ours to make");
        let spelled = scratch.join("spelled");
        std::os::unix::fs::symlink(&tree, &spelled).expect("the link is ours to make");
        let runner = FakeRunner::default()
            .with(REMOTES, "")
            .with(
                "bd where --json",
                &format!(r#"{{"path":"{}"}}"#, spelled.join(".beads").display()),
            )
            .failing("git rev-parse --show-toplevel", no_git())
            .failing("git remote get-url origin", no_git());

        let cfg = from_the_current_directory(&runner, &standing_in, None)
            .expect("the tree bd tracks is a project");

        assert_eq!(cfg.projects[0].path, tree);
        assert_eq!(cfg.projects[0].name, "dunwich");

        std::fs::remove_dir_all(&scratch).expect("the directory is ours to remove");
    }

    /// git answering is the whole answer: where it says where the repository
    /// starts, that is the root, whatever the tracker bd found sits beside.
    /// Nothing about a machine with git changes.
    #[test]
    fn a_repository_git_names_is_the_root_whatever_the_tracker_sits_beside() {
        let runner = a_tracked_repository().with(
            "bd where --json",
            r#"{"path":"/srv/work/dunwich/crates/dish/.beads"}"#,
        );

        let cfg = from_the_current_directory(&runner, Path::new("/srv/work/dunwich/src"), None)
            .expect("the repository is a project");

        assert_eq!(cfg.projects[0].path, PathBuf::from("/srv/work/dunwich"));
        assert_eq!(cfg.projects[0].name, "ground-station");
    }

    /// `BEADS_DIR` reaches a tracker from anywhere, so a directory in no
    /// repository is still worth reading; it is just its own project.
    #[test]
    fn a_tracker_outside_any_repository_is_read_from_where_bdi_was_run() {
        let runner = FakeRunner::default()
            .with(REMOTES, "")
            .with("bd where --json", r#"{"path":"/srv/beads/.beads"}"#)
            .failing("git rev-parse --show-toplevel", no_such_repository())
            .failing("git remote get-url origin", no_such_repository());

        let cfg = from_the_current_directory(&runner, Path::new("/srv/loose"), None)
            .expect("the directory is a project");

        assert_eq!(
            cfg.projects,
            vec![Project {
                name: "loose".to_string(),
                path: PathBuf::from("/srv/loose"),
                database: None,
                user: None,
                server: None,
                on_dolt_server: false,
                address: None,
                environment_command: None,
                credential_command: None,
                prefix: None,
                poll: Default::default(),
                events_journal: false,
                serve: None,
                badges: Vec::new(),
                repo: None,
                worktrees: Vec::new(),
            }]
        );
    }

    #[test]
    fn a_directory_beads_does_not_track_is_reported() {
        let runner = FakeRunner::default().with(REMOTES, "").failing(
            "bd where --json",
            RunFailure {
                kind: FailureKind::Unavailable,
                program: "bd".to_string(),
                detail: "bd exited 1 for a reason bdi cannot place".to_string(),
                unreadable: None,
                ran: None,
            },
        );

        let err = from_the_current_directory(&runner, Path::new("/srv/loose"), None)
            .unwrap_err()
            .to_string();

        assert!(err.contains("/srv/loose"), "got: {err}");
        assert!(err.contains("beads"), "got: {err}");
    }

    /// bd that never ran has said nothing about this directory, and telling
    /// someone to move is the wrong answer to a missing binary.
    #[test]
    fn a_bd_that_cannot_run_says_so_rather_than_blaming_the_directory() {
        let runner = FakeRunner::default().with(REMOTES, "").failing(
            "bd where --json",
            RunFailure::not_installed("bd", "No such file or directory (os error 2)"),
        );

        let err = from_the_current_directory(&runner, Path::new("/srv/loose"), None)
            .unwrap_err()
            .to_string();

        assert!(err.contains("bd is not installed"), "got: {err}");
        assert!(!err.contains("/srv/loose"), "got: {err}");
    }

    #[test]
    fn the_tracker_is_probed_where_bdi_was_run() {
        let runner = a_tracked_repository();

        from_the_current_directory(&runner, Path::new("/srv/work/dunwich/src"), None)
            .expect("the repository is a project");

        assert_eq!(
            runner.call("bd where --json").cwd,
            Some(PathBuf::from("/srv/work/dunwich/src"))
        );
    }

    /// What `git remote -v` prints for a checkout with these remotes, each
    /// fetching and pushing at the one URL.
    fn remotes(named: &[(&str, &str)]) -> String {
        named
            .iter()
            .flat_map(|(name, url)| {
                [
                    format!("{name}\t{url} (fetch)\n"),
                    format!("{name}\t{url} (push)\n"),
                ]
            })
            .collect()
    }

    const REMOTES: &str = "git remote -v";
    const SET_DEFAULT: &str = r"git config --get-regexp ^remote\..*\.gh-resolved$";

    /// The repository a configured project's gates wait in, from a checkout
    /// whose remotes git lists as `listed`, with `gh repo set-default` having
    /// written `resolved`.
    fn repository_from(listed: &str, resolved: Option<&str>) -> Option<String> {
        let runner = FakeRunner::default()
            .with("git worktree list --porcelain", ONE_CHECKOUT)
            .with(REMOTES, listed);
        let runner = match resolved {
            Some(resolved) => runner.with(SET_DEFAULT, resolved),
            None => runner.failing(SET_DEFAULT, no_such_repository()),
        };
        with_the_working_trees_git_lists(
            Config::from_toml(ONE_CONFIGURED_PROJECT).expect("the config parses"),
            &runner,
        )
        .projects[0]
            .repo
            .clone()
    }

    #[test]
    fn a_checkout_s_github_remote_is_the_repository_its_gates_wait_in() {
        for url in [
            "git@github.com:pilot/ground-station.git",
            "https://github.com/pilot/ground-station",
            "https://github.com/pilot/ground-station.git/",
            "ssh://git@github.com:22/pilot/ground-station.git",
            "git://GitHub.com/pilot/ground-station.git",
            "https://www.github.com/pilot/ground-station.git",
            "https://github.com/pilot/ground-station?redirect=elsewhere/landing-pad",
            "https://github.com/pilot/ground-station#elsewhere/landing-pad",
            "git@github.com:pilot/ground-station.git?redirect=elsewhere/landing-pad",
        ] {
            assert_eq!(
                repository_from(&remotes(&[("origin", url)]), None).as_deref(),
                Some("pilot/ground-station"),
                "{url}"
            );
        }
    }

    /// gh puts `upstream` first, then `github`, then `origin`, then the rest,
    /// and asks about the first where nothing says otherwise.
    #[test]
    fn the_remote_gh_ranks_first_is_the_repository() {
        let listed = remotes(&[
            ("fork", "git@github.com:pilot/fork.git"),
            ("origin", "git@github.com:pilot/origin.git"),
            ("upstream", "git@github.com:pilot/upstream.git"),
            ("github", "git@github.com:pilot/github.git"),
        ]);
        assert_eq!(
            repository_from(&listed, None).as_deref(),
            Some("pilot/upstream")
        );

        let listed = remotes(&[
            ("fork", "git@github.com:pilot/fork.git"),
            ("origin", "git@github.com:pilot/origin.git"),
            ("github", "git@github.com:pilot/github.git"),
        ]);
        assert_eq!(
            repository_from(&listed, None).as_deref(),
            Some("pilot/github")
        );

        let listed = remotes(&[
            ("fork", "git@github.com:pilot/fork.git"),
            ("origin", "git@github.com:pilot/origin.git"),
        ]);
        assert_eq!(
            repository_from(&listed, None).as_deref(),
            Some("pilot/origin")
        );
    }

    #[test]
    fn a_remote_off_github_is_not_the_repository() {
        for url in [
            "/srv/git/ground-station.git",
            "file:///srv/git/ground-station.git",
            "git@gitlab.example:pilot/ground-station.git",
            "https://github.com/pilot",
            "https://github.com/pilot/.git",
            "https://github.com/pilot/ground-station/tree/main",
        ] {
            assert_eq!(
                repository_from(&remotes(&[("origin", url)]), None),
                None,
                "{url}"
            );
        }
    }

    /// gh asks about a remote on a host other than github.com where it is
    /// signed in there, and passes it over where it is not, which bdi cannot
    /// tell apart. Either way, the remote below it is not the one gh would
    /// certainly ask about.
    #[test]
    fn a_checkout_whose_first_remote_is_off_github_names_no_repository() {
        for host in ["gitlab.example", "ghe.example", "github-work"] {
            let listed = remotes(&[
                ("origin", "git@github.com:pilot/ground-station.git"),
                ("upstream", &format!("git@{host}:pilot/ground-station.git")),
            ]);
            assert_eq!(repository_from(&listed, None), None, "{host}");
            assert_eq!(
                repository_from(&listed, Some("remote.upstream.gh-resolved base\n")),
                None,
                "{host}"
            );
        }

        let marked_on_github = remotes(&[
            ("origin", "git@github.com:pilot/ground-station.git"),
            ("upstream", "git@ghe.example:pilot/ground-station.git"),
        ]);
        assert_eq!(
            repository_from(&marked_on_github, Some("remote.origin.gh-resolved base\n")).as_deref(),
            Some("pilot/ground-station"),
            "a remote set-default marked on github.com is the one gh asks about"
        );
    }

    /// gh reads a remote by where it fetches from, where it pushes elsewhere.
    #[test]
    fn a_remote_is_read_by_where_it_fetches_from() {
        let listed = "origin\tgit@github.com:pilot/ground-station.git (fetch)\n\
                      origin\tgit@github.com:pilot/landing-pad.git (push)\n";
        assert_eq!(
            repository_from(listed, None).as_deref(),
            Some("pilot/ground-station")
        );
    }

    /// gh reads the push URL only where the fetch URL names no repository.
    #[test]
    fn a_remote_fetching_off_github_is_read_by_where_it_pushes() {
        let listed = "origin\t/srv/mirror/ground-station.git (fetch)\n\
                      origin\tgit@github.com:pilot/ground-station.git (push)\n";
        assert_eq!(
            repository_from(listed, None).as_deref(),
            Some("pilot/ground-station")
        );
    }

    /// `gh repo set-default` marks the remote it chose, and gh asks about
    /// that one whatever its rank.
    #[test]
    fn the_remote_gh_repo_set_default_chose_is_the_repository() {
        let listed = remotes(&[
            ("origin", "git@github.com:pilot/ground-station.git"),
            ("upstream", "git@github.com:mothership/ground-station.git"),
        ]);
        assert_eq!(
            repository_from(&listed, Some("remote.origin.gh-resolved base\n")).as_deref(),
            Some("pilot/ground-station")
        );
        assert_eq!(
            repository_from(
                &listed,
                Some("remote.upstream.gh-resolved elsewhere/ground-station\n")
            )
            .as_deref(),
            Some("elsewhere/ground-station")
        );
        assert_eq!(
            repository_from(
                &listed,
                Some("remote.upstream.gh-resolved ghe.example/elsewhere/ground-station\n")
            )
            .as_deref(),
            Some("elsewhere/ground-station"),
            "gh asks on the remote's own host"
        );
        assert_eq!(
            repository_from(
                &listed,
                Some("remote.upstream.gh-resolved elsewhere/ground-station.git\n")
            )
            .as_deref(),
            Some("elsewhere/ground-station.git"),
            "a mark names a repository, not a URL, so gh reads its name as written"
        );
        for named in ["elsewhere/", "/ground-station"] {
            assert_eq!(
                repository_from(
                    &listed,
                    Some(&format!("remote.upstream.gh-resolved {named}\n"))
                ),
                None,
                "gh refuses a mark naming no owner or no name: {named}"
            );
        }
    }

    /// git lists a remote's `gh-resolved` once for each file that sets it,
    /// the checkout's own last, and gh takes the last.
    #[test]
    fn the_last_mark_git_lists_for_a_remote_is_the_one_gh_reads() {
        let listed = remotes(&[
            ("origin", "git@github.com:pilot/ground-station.git"),
            ("upstream", "git@github.com:mothership/ground-station.git"),
        ]);
        assert_eq!(
            repository_from(
                &listed,
                Some(
                    "remote.upstream.gh-resolved elsewhere/ground-station\n\
                     remote.upstream.gh-resolved base\n"
                )
            )
            .as_deref(),
            Some("mothership/ground-station")
        );
        assert_eq!(
            repository_from(
                &listed,
                Some(
                    "remote.upstream.gh-resolved elsewhere/ground-station\n\
                     remote.upstream.gh-resolved \n"
                )
            )
            .as_deref(),
            Some("mothership/ground-station"),
            "an empty last mark leaves the remote unmarked"
        );
        assert_eq!(
            repository_from(
                &listed,
                Some(
                    "remote.origin.gh-resolved elsewhere/ground-station\n\
                     remote.origin.gh-resolved base\n"
                )
            )
            .as_deref(),
            Some("pilot/ground-station")
        );
    }

    /// A `gh-resolved` with no value marks nothing, and gh ranks the remotes
    /// as though it were not there.
    #[test]
    fn an_empty_mark_is_no_mark() {
        let listed = remotes(&[
            ("origin", "git@github.com:pilot/ground-station.git"),
            ("upstream", "git@github.com:mothership/ground-station.git"),
        ]);
        assert_eq!(
            repository_from(
                &listed,
                Some("remote.upstream.gh-resolved \nremote.elsewhere.gh-resolved base\n")
            )
            .as_deref(),
            Some("mothership/ground-station")
        );
    }

    #[test]
    fn a_checkout_with_no_github_remote_has_no_repository() {
        assert_eq!(repository_from("", None), None);
    }

    /// A repository the config names is the reader's word, and git is not
    /// asked to second-guess it.
    #[test]
    fn a_configured_repository_outranks_the_checkout_s_remotes() {
        let runner = FakeRunner::default()
            .with("git worktree list --porcelain", ONE_CHECKOUT)
            .with(
                REMOTES,
                &remotes(&[("origin", "git@github.com:pilot/ground-station.git")]),
            );

        let cfg = with_the_working_trees_git_lists(
            Config::from_toml(&format!(
                "{ONE_CONFIGURED_PROJECT}repo = \"pilot/elsewhere\"\n"
            ))
            .expect("the config parses"),
            &runner,
        );

        assert_eq!(cfg.projects[0].repo.as_deref(), Some("pilot/elsewhere"));
        assert!(runner.calls().iter().all(|call| call.argv != REMOTES));
    }

    #[test]
    fn the_project_found_in_the_current_directory_waits_in_its_checkout_s_repository() {
        let runner = a_tracked_repository()
            .with(
                REMOTES,
                &remotes(&[("origin", "git@github.com:pilot/ground-station.git")]),
            )
            .failing(SET_DEFAULT, no_such_repository());

        let cfg = from_the_current_directory(&runner, Path::new("/srv/work/dunwich"), None)
            .expect("the repository is a project");

        assert_eq!(
            cfg.projects[0].repo.as_deref(),
            Some("pilot/ground-station")
        );
        assert_eq!(
            runner.call(REMOTES).cwd,
            Some(PathBuf::from("/srv/work/dunwich"))
        );
    }
}
