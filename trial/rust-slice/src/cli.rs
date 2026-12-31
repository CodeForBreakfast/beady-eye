//! What `bdi` does when it is run: the arguments it takes, the config those
//! arguments resolve against, and whether the snapshot is drawn or printed.

use std::io::{ErrorKind, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context;
use clap::Parser;

use crate::app::Asked;
use crate::app::{Armed, Arming};
use crate::clock;
use crate::collect::agents::Agents;
use crate::collect::bd;
use crate::collect::discovery;
use crate::collect::environment::{self, EnvironmentCache};
use crate::collect::herdr;
use crate::collect::run::{RealRunner, Runner};
use crate::config::Config;
use crate::model::snapshot::Filter;

/// Where the config lives when nothing says otherwise.
const DEFAULT_CONFIG: &str = "~/.config/beady-eye/config.toml";

/// The variable that names the project when no config file names one, ahead
/// of the name its repository or directory would give it.
const PROJECT_IN_THE_ENVIRONMENT: &str = "BDI_PROJECT";

/// The view is drawn on the alternate screen, so a `bdi` whose output is a
/// pipe has nowhere to draw and `--json` is the only thing it can give.
const NO_TERMINAL: u8 = 2;

/// How long a project that does not poll goes unread before its rows are
/// marked as nothing vouching for them.
const COVERED_FOR: Duration = Duration::from_secs(60);

#[derive(Parser)]
#[command(name = "bdi", version, about)]
struct Cli {
    /// Emit the snapshot as JSON.
    #[arg(long)]
    json: bool,

    /// Draw every tree, including those with no live agent.
    #[arg(long)]
    all: bool,
}

impl Cli {
    /// Which trees are drawn.
    fn filter(&self) -> Filter {
        if self.all {
            Filter::All
        } else {
            Filter::LiveAgents
        }
    }
}

pub fn run() -> anyhow::Result<ExitCode> {
    let cli = Cli::parse();
    clock::stop_where_the_environment_says()?;

    let home = std::env::var_os("HOME").map(PathBuf::from);
    let cwd = std::env::current_dir().context("finding the current directory")?;
    let cfg =
        config_for_wherever_bdi_was_run(&RealRunner, &expand_tilde(DEFAULT_CONFIG, home), &cwd)?;

    let filter = cli.filter();
    if cli.json {
        let snapshot = crate::app::run(
            &cfg,
            &herdr::Herdr::new(&RealRunner),
            &bd::Cli::new(&RealRunner)
                .waiting_at_most(cfg.bd.deadline())
                .caching_environments(EnvironmentCache::here()),
            filter,
            clock::now(),
        );
        print_document(&serde_json::to_string_pretty(&snapshot)?)?;
        return Ok(ExitCode::SUCCESS);
    }

    if !std::io::stdout().is_terminal() {
        eprintln!("bdi's view needs a terminal; re-run with --json");
        return Ok(ExitCode::from(NO_TERMINAL));
    }

    // The config the run starts on, kept back for the loop to be set up
    // from. The collector takes the other copy below.
    let started_on = cfg.clone();
    let mut collection = crate::app::Collection::default();
    let trackers = bd::Cli::new(&RealRunner)
        .waiting_at_most(cfg.bd.deadline())
        .caching_environments(EnvironmentCache::here());
    let agents: Box<dyn Agents> = Box::new(herdr::Herdr::new(&RealRunner));
    let provider = agents.name();
    crate::tui::run(
        &started_on,
        filter,
        arming(),
        provider,
        Box::new(move |asked| match asked {
            Asked::Read(wanted) => {
                let collected =
                    collection.collect(&cfg, &*agents, &trackers, &wanted, filter, clock::now());
                Some(collected.into())
            }
            Asked::Focused(focused) => {
                collection.focus_on(focused);
                let redrawn = collection.redraw(&cfg, &*agents, &trackers, filter, clock::now());
                Some(redrawn.into())
            }
            Asked::Look => Some(collection.look(&cfg, &*agents, &trackers, filter, clock::now())),
        }),
    )?;

    Ok(ExitCode::SUCCESS)
}

/// A reader that went before the document was written, as `jq` does when it
/// exits early, is not a failure: nobody is left to read it.
fn print_document(document: &str) -> std::io::Result<()> {
    match writeln!(std::io::stdout(), "{document}") {
        Err(gone) if gone.kind() == ErrorKind::BrokenPipe => Ok(()),
        written => written,
    }
}

/// The projects `cfg` reads, each armed to poll as its own `poll` says.
fn arming() -> Arming {
    Box::new(move |cfg: &Config| {
        cfg.read()
            .map(|project| {
                Armed::as_poll_says(project.name.clone(), project.poll, cfg.tui.refresh())
                    .lapsing_after(COVERED_FOR)
            })
            .collect()
    })
}

/// A config file's text, as the config this run reads: scoped, and with each
/// project read knowing its working trees. The file says where a project is;
/// git says where else the same project is, because a seat working in a linked
/// worktree is working in the project.
///
/// In that order. The scope is settled before git is asked where each
/// project is worked, because asking is a `git worktree list` in the
/// project's own directory — a project the run left out would otherwise
/// still be gone to, which is the gathering scoping exists to avoid. The
/// whole config is parsed first either way: what `[roots.explicit]` is
/// checked against is the config as written, not the part of it this run
/// reads.
///
/// A project on a server is read in the directory kept for its database
/// under `trackers_kept_in`.
fn config_for_this_run(
    text: &str,
    runner: &dyn Runner,
    cwd: &Path,
    trackers_kept_in: Option<&Path>,
) -> anyhow::Result<Config> {
    let cfg = Config::from_toml(text)?.keeping_trackers_in(trackers_kept_in)?;
    let cfg = discovery::scoped_to_the_directory(cfg, runner, cwd);
    Ok(discovery::with_the_working_trees_git_lists(cfg, runner))
}

/// The config, or — where there is no config file at all — the repository the
/// current directory sits in. Only an absent file falls back; one that is
/// there and will not open is still an error.
///
/// The one project discovery finds is everything there is, so the directory
/// has nothing to choose between and the run reads it as everything.
fn config_for_wherever_bdi_was_run(
    runner: &dyn Runner,
    path: &Path,
    cwd: &Path,
) -> anyhow::Result<Config> {
    match std::fs::read_to_string(path) {
        Ok(text) => config_for_this_run(
            &text,
            runner,
            cwd,
            environment::trackers_kept_here().as_deref(),
        ),
        Err(absent) if absent.kind() == ErrorKind::NotFound => {
            let named = std::env::var(PROJECT_IN_THE_ENVIRONMENT).ok();
            discovery::from_the_current_directory(runner, cwd, named.as_deref()).with_context(
                || {
                    format!(
                        "there is no config at {}, so bdi read the current directory",
                        path.display()
                    )
                },
            )
        }
        Err(unreadable) => {
            Err(unreadable).with_context(|| format!("reading the config at {}", path.display()))
        }
    }
}

/// `~` belongs to the shell, so a config path written with one is expanded
/// here rather than handed to the filesystem verbatim.
fn expand_tilde(path: &str, home: Option<PathBuf>) -> PathBuf {
    match (path.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::run::testing::FakeRunner;
    use crate::collect::run::{Env, RunFailure};
    use crate::config::Scope;
    use clap::CommandFactory;

    /// A config file naming one project, and git's answer for where that
    /// project's repository is worked in.
    const ONE_PROJECT: &str = r#"
[[projects]]
name = "dunwich"
path = "/srv/work/dunwich"
"#;

    const TWO_PROJECTS: &str = r#"
[[projects]]
name = "dunwich"
path = "/srv/work/dunwich"

[[projects]]
name = "ferry"
path = "/srv/work/ferry"
"#;

    const A_WORKTREE_PER_SEAT: &str = "\
worktree /srv/work/dunwich
HEAD 4d3c1f0e9b8a7c6d5e4f3a2b1c0d9e8f7a6b5c4d
branch refs/heads/main

worktree /tmp/seat-a/wt
HEAD 1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b
detached
";

    /// A config file of our own, written where the test can hand its path to
    /// the thing that reads it.
    fn a_config_file(named: &str) -> PathBuf {
        a_config_file_holding(named, ONE_PROJECT)
    }

    fn a_config_file_holding(named: &str, text: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("bdi-{named}-{}.toml", std::process::id()));
        std::fs::write(&path, text).expect("the file is ours to write");
        path
    }

    /// Where a run was started, which is how one `bdi` per desktop is told
    /// which project to read.
    fn started_in(cwd: &'static str) -> &'static Path {
        Path::new(cwd)
    }

    /// Somewhere no configured project holds, from which a run reads every
    /// project, for the tests that are not about scoping.
    fn every_project() -> &'static Path {
        started_in("/home/elsewhere")
    }

    fn read_by(cfg: &Config) -> Vec<&str> {
        cfg.read().map(|p| p.name.as_str()).collect()
    }

    /// Each directory a call was made in, once, in the order first entered.
    /// The argv is the same line whichever project it is asked about, so the
    /// directory is what says which project a call was for.
    fn directories_entered(runner: &FakeRunner) -> Vec<Option<PathBuf>> {
        let mut entered = Vec::new();
        for call in runner.calls() {
            if !entered.contains(&call.cwd) {
                entered.push(call.cwd);
            }
        }
        entered
    }

    /// A runner that fails the test on any call made under a directory the
    /// scope left out. Not entering an excluded project is the property
    /// scoping exists for, so it is measured on every call rather than read
    /// back off the ones a test thought to look for.
    struct NeverEntering {
        forbidden: PathBuf,
        inner: FakeRunner,
    }

    fn never_entering(forbidden: &str, inner: FakeRunner) -> NeverEntering {
        NeverEntering {
            forbidden: PathBuf::from(forbidden),
            inner,
        }
    }

    impl Runner for NeverEntering {
        fn run(
            &self,
            program: &str,
            args: &[&str],
            cwd: Option<&Path>,
            env: &Env,
        ) -> Result<String, RunFailure> {
            if let Some(entered) = cwd.filter(|cwd| cwd.starts_with(&self.forbidden)) {
                panic!(
                    "`{program} {}` was run in {}, which the scope left out",
                    args.join(" "),
                    entered.display()
                );
            }
            self.inner.run(program, args, cwd, env)
        }
    }

    /// git as a machine with two projects checked out answers it: dunwich
    /// worked in its checkout and a seat's worktree, ferry in its checkout
    /// alone.
    fn two_repositories() -> FakeRunner {
        FakeRunner::default()
            .with("git worktree list --porcelain", A_WORKTREE_PER_SEAT)
            .with("git remote -v", "")
    }

    // ---- the directory decides the read set --------------------------------

    /// One `bdi` per desktop: started under one of the configured projects
    /// it reads that project, and nothing goes near the other.
    #[test]
    fn bdi_started_under_a_configured_project_reads_that_project_alone() {
        let runner = never_entering("/srv/work/ferry", two_repositories());

        let cfg = config_for_this_run(
            TWO_PROJECTS,
            &runner,
            started_in("/srv/work/dunwich/src"),
            None,
        )
        .expect("the config is ours to read");

        assert_eq!(read_by(&cfg), ["dunwich"]);
        assert_eq!(
            cfg.scope,
            Scope::Directory {
                project: "dunwich".to_string(),
                widened: Vec::new(),
            }
        );
        assert!(
            cfg.projects[0]
                .holds(Path::new("/tmp/seat-a/wt/src"))
                .is_some(),
            "the project read still learns its working trees"
        );
    }

    /// A seat works in a linked worktree outside the project's tree, and the
    /// scope is decided before any project has been asked where it is
    /// worked. One `git worktree list` from the directory itself names the
    /// checkout it was cut from, and that is under the project.
    #[test]
    fn bdi_started_in_a_linked_worktree_of_a_project_reads_that_project() {
        let runner = never_entering("/srv/work/ferry", two_repositories());

        let cfg = config_for_this_run(
            TWO_PROJECTS,
            &runner,
            started_in("/tmp/seat-a/wt/src"),
            None,
        )
        .expect("the config is ours to read");

        assert_eq!(read_by(&cfg), ["dunwich"]);
        let from_the_directory: Vec<String> = runner
            .inner
            .calls()
            .into_iter()
            .filter(|c| c.cwd.as_deref() == Some(Path::new("/tmp/seat-a/wt/src")))
            .map(|c| c.argv)
            .collect();
        assert_eq!(
            from_the_directory,
            ["git worktree list --porcelain"],
            "one git call from the directory, and nothing else runs there"
        );
    }

    /// Started outside every configured project, a run reads them all.
    #[test]
    fn bdi_started_outside_every_project_reads_every_configured_project() {
        let runner = two_repositories();

        let cfg = config_for_this_run(TWO_PROJECTS, &runner, every_project(), None)
            .expect("the config is ours to read");

        assert_eq!(read_by(&cfg), ["dunwich", "ferry"]);
        assert_eq!(cfg.scope, Scope::Everything);
    }

    /// The no-config run is unchanged: the one project it discovers is
    /// everything there is, and the screen has nothing to say about a scope.
    #[test]
    fn a_run_with_no_config_file_reads_the_discovered_project_as_everything() {
        let absent =
            std::env::temp_dir().join(format!("bdi-absent-everything-{}.toml", std::process::id()));
        let runner = FakeRunner::default()
            .with("bd where --json", "{}")
            .with("git rev-parse --show-toplevel", "/srv/work/dunwich")
            .with("git worktree list --porcelain", A_WORKTREE_PER_SEAT)
            .with("git remote -v", "")
            .with("git remote get-url origin", "git@host:owner/dunwich.git");

        let cfg =
            config_for_wherever_bdi_was_run(&runner, &absent, started_in("/srv/work/dunwich/src"))
                .expect("the directory is a project");

        assert_eq!(read_by(&cfg), ["dunwich"]);
        assert_eq!(cfg.scope, Scope::Everything);
    }

    /// git, as far as reading a config needs it: the one listing, whatever
    /// is asked and wherever it is asked from.
    struct ARepositoryWorkedInTwoPlaces;

    impl Runner for ARepositoryWorkedInTwoPlaces {
        fn run(
            &self,
            _program: &str,
            _args: &[&str],
            _cwd: Option<&Path>,
            _env: &Env,
        ) -> Result<String, RunFailure> {
            Ok(A_WORKTREE_PER_SEAT.to_string())
        }
    }

    #[test]
    fn the_config_found_where_bdi_looks_learns_its_working_trees() {
        let path = a_config_file("default-config");

        let cfg =
            config_for_wherever_bdi_was_run(&ARepositoryWorkedInTwoPlaces, &path, every_project())
                .expect("the config is ours to read");

        assert!(
            cfg.projects[0]
                .holds(Path::new("/tmp/seat-a/wt/src"))
                .is_some(),
            "a seat in a linked worktree is working in the project"
        );

        std::fs::remove_file(&path).expect("the file is ours to remove");
    }

    /// Only an absent config falls back. One that is there and will not open
    /// is an error, because reading the current directory instead would answer
    /// a question the user did not ask and look like it had answered theirs.
    #[test]
    fn a_config_that_will_not_open_is_an_error_rather_than_a_fallback() {
        let a_directory = std::env::temp_dir();

        let refused = config_for_wherever_bdi_was_run(
            &ARepositoryWorkedInTwoPlaces,
            &a_directory,
            every_project(),
        )
        .expect_err("a directory is not a config file");

        assert!(
            format!("{refused:#}")
                .contains(&format!("reading the config at {}", a_directory.display())),
            "a config that will not open should be reported as itself, not as \
             a missing one; said: {refused:#}"
        );
    }

    /// Asking git where a project is worked is a subprocess in that project's
    /// own directory, so it is gathering like any other and a scope has to
    /// come first. It did not: `git worktree list` ran in every configured
    /// project's path before the scope was applied, which the collection
    /// tests could not see because they are handed a config that has already
    /// been through this.
    #[test]
    fn a_project_the_scope_left_out_is_not_even_asked_where_it_is_worked() {
        let runner = FakeRunner::default()
            .with("git worktree list --porcelain", A_WORKTREE_PER_SEAT)
            .with("git remote -v", "");

        config_for_this_run(TWO_PROJECTS, &runner, started_in("/srv/work/dunwich"), None)
            .expect("the config is ours to read");

        let asked = directories_entered(&runner);
        assert!(
            !asked.contains(&Some(PathBuf::from("/srv/work/ferry"))),
            "ferry was scoped out, so nothing should have gone to its directory; asked {asked:?}"
        );
        assert!(
            asked.contains(&Some(PathBuf::from("/srv/work/dunwich"))),
            "dunwich was scoped in, so git was asked where it is worked; asked {asked:?}"
        );
    }

    /// A project on a server has no checkout for git to be asked about, and
    /// is read from the directory kept for its database.
    #[test]
    fn a_project_on_a_server_is_not_asked_where_it_is_worked() {
        let runner = FakeRunner::default()
            .with("git worktree list --porcelain", A_WORKTREE_PER_SEAT)
            .with("git remote -v", "");

        let cfg = config_for_this_run(
            "[dolt]\nhost = \"db.example.invalid\"\nport = 3306\nuser = \"reader\"\n\n[[projects]]\nname = \"arkham\"\ndatabase = \"arkham\"\n\n[[projects]]\nname = \"dunwich\"\npath = \"/srv/work/dunwich\"\n",
            &runner,
            every_project(),
            Some(Path::new("/srv/kept/trackers")),
        )
        .expect("the config is ours to read");

        assert_eq!(
            directories_entered(&runner),
            ["/home/elsewhere", "/srv/work/dunwich"].map(|at| Some(PathBuf::from(at))),
            "git is asked of where bdi was started and of the one checkout"
        );
        assert_eq!(
            cfg.projects[0].path,
            PathBuf::from("/srv/kept/trackers/arkham")
        );
    }

    #[test]
    fn the_command_line_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn the_about_line_leads_with_the_trees_then_the_agents() {
        let about = Cli::command()
            .get_about()
            .expect("bdi has an about")
            .to_string();

        assert_eq!(
            about,
            "Draws the work in your beads trackers as trees, with what each agent \
             is doing beside the bead it works."
        );
    }

    #[test]
    fn a_leading_tilde_becomes_the_home_directory() {
        let path = expand_tilde(DEFAULT_CONFIG, Some(PathBuf::from("/home/pilot")));

        assert_eq!(
            path,
            PathBuf::from("/home/pilot/.config/beady-eye/config.toml")
        );
    }

    #[test]
    fn a_path_that_names_no_home_is_left_as_written() {
        for path in ["/etc/beady-eye.toml", "~elsewhere/config.toml"] {
            assert_eq!(
                expand_tilde(path, Some(PathBuf::from("/home/pilot"))),
                PathBuf::from(path)
            );
        }
    }

    /// Without a `HOME` there is nothing to expand to, and a path we cannot
    /// resolve is better reported by the open that fails than guessed at.
    #[test]
    fn without_a_home_the_path_is_left_as_written() {
        assert_eq!(
            expand_tilde(DEFAULT_CONFIG, None),
            PathBuf::from(DEFAULT_CONFIG)
        );
    }
}
