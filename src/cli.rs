//! What `bdi` does when it is run: the arguments it takes, the config those
//! arguments resolve against, and whether the snapshot is drawn or printed.

use std::io::{ErrorKind, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, ExitStatus};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use anyhow::Context;
use chrono::{DateTime, Utc};
use clap::builder::Resettable;
use clap::{Args, Parser, Subcommand};

use crate::app::{
    allocate_from_one_arena, armed_unread, hold, raise_the_open_files_limit, serve, Armed, Arming,
    Hold, Parses, ReadingTrackers, Reload, Watching, CHECKED_EVERY,
};
use crate::app::{Asked, Wanted};
use crate::clock;
use crate::collect::agents::Agents;
use crate::collect::bd;
use crate::collect::changes;
use crate::collect::discovery;
use crate::collect::environment::{self, EnvironmentCache};
use crate::collect::hc;
use crate::collect::herdr;
use crate::collect::reads;
use crate::collect::run::{self, RealRunner, Runner};
use crate::collect::stream;
use crate::collect::tracker::Trackers;
use crate::collect::watched::{Through, ToAView};
use crate::config::{Config, Delivery, Poll, Project};
use crate::model::join::BeadKey;
use crate::model::snapshot::{DependencyListing, Filter, Listing, Only, ReadyListing, Snapshot};
use crate::tui::Hearing;
use crate::view::forest::ready_list;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

mod gates;
mod web;

/// Where the config lives when nothing says otherwise.
const DEFAULT_CONFIG: &str = "~/.config/beady-eye/config.toml";

/// The variable that names the project when no config file names one, ahead
/// of the name its repository or directory would give it.
const PROJECT_IN_THE_ENVIRONMENT: &str = "BDI_PROJECT";

/// The part of `--help` that says which scope fits which question.
const WHICH_PROJECTS_A_RUN_READS: &str = "\
Which projects a run reads:
  Every project a run reads adds its tracker's reads and its trees, so
  read the fewest projects that answer the question.

  bdi
      Reads the project whose directory bdi is started in. Fits one
      project's work. Started outside every configured project, it reads
      them all. A blocker in another project is read too, where that
      project's config states the blocker's prefix, and only what the
      blocker reaches is drawn from it.
  bdi <project>:<bead-id>
      Adds that bead's project to the directory's, and reads blockers in
      other projects as above. Started in the bead's own project, it is
      the cheapest way to see one bead with everything it waits on.
      Only a project holding a named bead is narrowed to that bead's
      trees under --json. A run started elsewhere also writes every tree
      of the directory's project.
  --project <NAME>...
      Reads exactly the projects named. Fits a known set of projects. A
      blocker in a project left out is reported as not read, and a bead
      named in one is refused.
  --all-projects
      Reads every project. Fits a question about all of them, such as
      what waits on a bead or which beads anywhere are labelled human.
      A bead named with it does not narrow the other projects.";

/// The view is drawn on the alternate screen, so a `bdi` whose output is a
/// pipe has nowhere to draw and `--json` is the only thing it can give.
const NO_TERMINAL: u8 = 2;

#[derive(Parser)]
#[command(
    name = "bdi",
    version,
    about,
    args_conflicts_with_subcommands = true,
    after_help = WHICH_PROJECTS_A_RUN_READS
)]
struct Cli {
    #[command(subcommand)]
    passing: Option<Passing>,

    /// Read the configuration from this file, rather than
    /// ~/.config/beady-eye/config.toml.
    #[arg(long)]
    config: Option<String>,

    #[command(flatten)]
    view: ViewOptions,
}

/// What the view is asked to read, draw or print.
#[derive(Args)]
struct ViewOptions {
    /// Start focused on this bead, as Shift+F on it would. Write it as
    /// <project>:<bead-id> where bdi is reading more than one project; a bare
    /// id means the one project being read. A bead under a project the
    /// directory left out reads that project too. Under --json, a project
    /// with a bead named in it writes only the trees those beads are in.
    /// Under --beads, only each named bead's dependency tree is written.
    #[arg(value_name = "BEAD-ID")]
    beads: Vec<String>,

    /// Read only the projects named, repeating the option for each, from
    /// wherever bdi is started. The ones left out are not read at all,
    /// rather than read and hidden, even where one holds a blocker.
    #[arg(long = "project", value_name = "NAME")]
    projects: Vec<String>,

    /// Read every configured project, wherever bdi is started. This is the
    /// costliest read, so keep it for a question about every project.
    #[arg(long = "all-projects", conflicts_with = "projects")]
    all_projects: bool,

    /// Emit the snapshot as JSON.
    #[arg(long)]
    json: bool,

    /// Emit each unfinished bead once as JSON: whether it is ready, what
    /// blocks it in its own project or another, which blockers no project it
    /// read holds and why, the agent on it, and its parent,
    /// labels, description, created date and metadata. Beads with no live agent in their tree are
    /// listed too. With --ready, list only the beads the ready list draws, as
    /// in_progress and ready, in the order it draws them. With a bead named,
    /// list that bead and everything it depends on in any project, never
    /// following a parent link: the ready beads, the ready gates apart from
    /// them, and every other bead as waiting, with the dependencies it is
    /// still waiting on.
    #[arg(long = "beads", conflicts_with_all = ["json", "all"])]
    each_bead: bool,

    /// Under --beads, list only the beads carrying every label named,
    /// repeating the option or naming them between commas.
    #[arg(
        long = "label",
        value_name = "LABEL",
        value_delimiter = ',',
        requires = "each_bead"
    )]
    labels: Vec<String>,

    /// Under --beads, list only the beads of this type, as bd names it.
    #[arg(long = "type", value_name = "TYPE", requires = "each_bead")]
    issue_type: Option<String>,

    /// Under --beads, list only the beads assigned to this assignee.
    #[arg(long, requires = "each_bead")]
    assignee: Option<String>,

    /// Under --beads, list only the beads beneath this one by parent links,
    /// at any depth. Write it as a bead named beside bdi is written.
    #[arg(long, value_name = "BEAD-ID", requires = "each_bead")]
    parent: Option<String>,

    /// Under --beads, leave each bead's description out, as bd's --brief
    /// does.
    #[arg(long, requires = "each_bead")]
    brief: bool,

    /// Draw every tree, including those with no live agent.
    #[arg(long)]
    all: bool,

    /// Start in the ready list: the beads in progress or with a live agent
    /// on them, then the beads ready to start, each once, by priority and
    /// then age. r switches between the list and the forest.
    #[arg(long, conflicts_with = "json")]
    ready: bool,

    #[command(flatten)]
    polling: PollSwitch,

    /// Watch for reports that a project's work has moved on this socket,
    /// rather than the one the config names or the one under
    /// $XDG_RUNTIME_DIR. A second bdi on one machine needs this to have a
    /// channel of its own.
    #[arg(long, value_name = "PATH")]
    socket: Option<PathBuf>,
}

impl ViewOptions {
    /// Which trees are drawn.
    fn filter(&self) -> Filter {
        if self.all {
            Filter::All
        } else {
            Filter::LiveAgents
        }
    }
}

/// A command `bdi` passes to bd rather than draws.
#[derive(Subcommand)]
enum Passing {
    /// Run one of bd's light-touch writes against a configured project's
    /// tracker, entered and credentialled as bdi reads it: `human respond`,
    /// `defer --until`, `comments add`, `close`, `reopen`, `human dismiss`,
    /// `unclaim --if-assignee`, `update --priority`, or `update
    /// --set-metadata` and `--unset-metadata` on a key the config allows. No
    /// other bd command is passed, and no flag but those each write takes.
    Bd {
        /// The configured project whose tracker the command is run against.
        project: String,
        /// The command, then its bead and what it writes: `human respond`
        /// with the response, `defer` with `--until <date>`, `comments add`
        /// with the text, `close` with an optional `--reason`, `reopen`,
        /// `human dismiss` with an optional reason, `unclaim` with
        /// `--if-assignee <holder>`, or `update` with `--priority <p>`,
        /// `--set-metadata <key>=<value>` or `--unset-metadata <key>`.
        #[arg(
            value_name = "ARGS",
            required = true,
            trailing_var_arg = true,
            allow_hyphen_values = true
        )]
        asked: Vec<String>,
    },
    /// Read a configured project's tracker as bdi bd enters it, and print
    /// bd's JSON as bd wrote it: any bead whatever its status, a list of
    /// beads, or the tracker's events. Made only when asked, never by a view.
    /// A tracker bd cannot read exits non-zero with bd's error, never with an
    /// empty answer.
    Read {
        /// The configured project whose tracker is read.
        project: String,
        /// Read the configuration from this file, rather than
        /// ~/.config/beady-eye/config.toml.
        #[arg(long)]
        config: Option<String>,
        #[command(subcommand)]
        read: ReadCommand,
    },
    /// Hold every configured project's beads as last read, reading each
    /// tracker as a view does, and take producers' reports on a socket of its
    /// own. One per machine, run under whatever supervises your processes.
    Watch {
        /// Take connections on this socket, rather than the one the config names or
        /// the one under $XDG_RUNTIME_DIR.
        #[arg(long, value_name = "PATH")]
        socket: Option<PathBuf>,
        /// Read the configuration from this file, rather than
        /// ~/.config/beady-eye/config.toml.
        #[arg(long)]
        config: Option<String>,
    },
    /// Serve the forest over HTTP as a read-only web page, and each bead's own
    /// page at /<project>/<bead-id>. Only this machine can reach the page
    /// unless --listen gives an address others can.
    /// Every configured project is read unless --project names some, and with
    /// no config file, the project bdi web was started in. Trackers are read
    /// as the view reads them, through the watcher where one answers, and no
    /// agent provider is asked, so every tree is drawn.
    // Without these resets, a --beads filter given without --beads, or
    // --json or --beads beside an option they conflict with, would be a parse
    // error rather than a refusal.
    #[command(
        mut_arg("labels", |arg| arg.requires(Resettable::Reset)),
        mut_arg("issue_type", |arg| arg.requires(Resettable::Reset)),
        mut_arg("assignee", |arg| arg.requires(Resettable::Reset)),
        mut_arg("parent", |arg| arg.requires(Resettable::Reset)),
        mut_arg("brief", |arg| arg.requires(Resettable::Reset)),
        mut_arg("each_bead", |arg| arg.conflicts_with(Resettable::Reset)),
        mut_arg("ready", |arg| arg.conflicts_with(Resettable::Reset))
    )]
    Web {
        /// Take requests on this address and port, such as 0.0.0.0:8080.
        /// Without it bdi web takes 127.0.0.1:23239, which only this machine
        /// can reach, or the next free port above it where that one is in use.
        #[arg(long, value_name = "ADDRESS", value_parser = an_address_with_a_port)]
        listen: Option<String>,
        /// Answer requests sent to this host name, spelled as a request's Host
        /// header spells it, on any port. Give it once for each name. Requests sent to
        /// localhost or to an address are answered without it, and every other
        /// request is refused with 421 Misdirected Request.
        #[arg(long = "allow-host", value_name = "NAME")]
        allow_hosts: Vec<String>,
        /// Take writes from the page, each made through bdi bd. bdi web asks
        /// nobody to log in, so whoever reaches the page can write, and every
        /// write is made as the one actor [web] actor names, which it needs
        /// to start. Without this the page offers no write and refuses every
        /// one.
        #[arg(long)]
        writes: bool,
        /// Read the configuration from this file, rather than
        /// ~/.config/beady-eye/config.toml.
        #[arg(long)]
        config: Option<String>,
        #[command(
            flatten,
            next_help_heading = "The view's options, which bdi web honours or refuses with a reason"
        )]
        view: ViewOptions,
    },
    /// Settle every configured project's gh:pr, gh:issue, gh:release, gh:run
    /// and timer gates, looking again every [gates] poll_seconds: close a gate
    /// whose pull request merged, whose issue closed, whose workflow run
    /// succeeded, or whose repository published a release after the gate was
    /// made, and comment on the beads
    /// behind one whose pull request closed unmerged. Close a timer gate at
    /// its deadline.
    /// Where bdi watch runs on the machine, a tracker that does not poll is
    /// read again once the watcher says it changed.
    /// Each look is reported on stdout. Run one per GitHub login, under
    /// whatever supervises your processes.
    Gates {
        /// Read the configuration from this file, rather than
        /// ~/.config/beady-eye/config.toml.
        #[arg(long)]
        config: Option<String>,
        /// Also take GitHub's pull_request webhook deliveries over HTTP on
        /// this address, such as 0.0.0.0:8080, and settle the pull request
        /// each one names as it arrives. The secret they are signed with is
        /// read from --webhook-secret-file, or from BDI_GATES_WEBHOOK_SECRET.
        #[arg(long, value_name = "ADDRESS")]
        listen: Option<String>,
        /// Read the secret GitHub signs each delivery with from this file.
        #[arg(long, value_name = "PATH", requires = "listen")]
        webhook_secret_file: Option<PathBuf>,
        /// Take producers' reports on this socket. A project that does not
        /// poll, or whose poll a producer has stood down, is read on a look
        /// only when its producer says it changed.
        #[arg(long, value_name = "PATH")]
        socket: Option<PathBuf>,
        #[command(flatten)]
        polling: PollSwitch,
    },
}

impl Passing {
    /// What it is called on the command line, where it goes on running and so
    /// needs a clock that moves.
    fn goes_on_running(&self) -> Option<&'static str> {
        match self {
            Self::Watch { .. } => Some("watch"),
            Self::Web { .. } => Some("web"),
            Self::Gates { .. } => Some("gates"),
            Self::Bd { .. } | Self::Read { .. } => None,
        }
    }
}

/// What `bdi read` reads.
#[derive(Subcommand)]
enum ReadCommand {
    /// One bead, whatever its status, with its comments and the beads that
    /// depend on it, as bd show --json --include-comments
    /// --include-dependents prints it.
    Show {
        /// The bead's id.
        id: String,
    },
    /// Every bead in the statuses named, or in any status where none is
    /// named, gates, infrastructure beads, templates and wisps included, as
    /// bd list --json prints them.
    List {
        /// List only the beads in one of these statuses, as bd stores them,
        /// repeating the option or naming them between commas.
        #[arg(long = "status", value_name = "STATUS", value_delimiter = ',')]
        statuses: Vec<String>,
        /// List only the beads carrying every label named, repeating the
        /// option or naming them between commas.
        #[arg(long = "label", value_name = "LABEL", value_delimiter = ',')]
        labels: Vec<String>,
    },
    /// The tracker's events journal after a sequence number, one record per
    /// line, as bd events tail --json prints it. Read only from a project
    /// whose config sets events_journal = true.
    Events {
        /// Print the records numbered after this one.
        #[arg(long, value_name = "SEQ")]
        since: u64,
        /// Print at most this many records, and at least one.
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
        limit: Option<u64>,
    },
}

impl ReadCommand {
    fn read(&self) -> reads::Read {
        match self {
            ReadCommand::Show { id } => reads::Read::Bead { id: id.clone() },
            ReadCommand::List { statuses, labels } => reads::Read::Beads {
                statuses: statuses.clone(),
                labels: labels.clone(),
            },
            ReadCommand::Events { since, limit } => reads::Read::Events {
                since: *since,
                limit: *limit,
            },
        }
    }
}

/// The run-level switch `Polling` is read from.
#[derive(Args)]
struct PollSwitch {
    /// Poll every project this run, whatever the config says about each.
    #[arg(long, conflicts_with = "no_poll")]
    poll: bool,

    /// Poll no project this run, whatever the config says about each.
    #[arg(long = "no-poll")]
    no_poll: bool,
}

/// What this run was told about where to watch, over what its config says.
/// Nothing where neither said, which leaves the path to be derived.
///
/// A run-level override as well as a config key for the reason `--poll` has
/// one, and a sharper one: the config file is per user, so two `bdi`s reading
/// it are told one path and the second is refused the channel. That is the
/// normal case here rather than an edge — a run in a worktree beside a run in
/// the checkout — and it is the whole of why a key alone would not do.
fn told_where_to_watch(view: &ViewOptions, cfg: &Config) -> Option<PathBuf> {
    view.socket.clone().or_else(|| cfg.changes.socket.clone())
}

/// Where producers report to this run: where it was told to watch, or where
/// writers find `bdi` where it was told nothing.
fn where_producers_find_this_run(view: &ViewOptions, cfg: &Config) -> Option<PathBuf> {
    changes::where_writers_find_bdi(told_where_to_watch(view, cfg))
}

/// What this run said about polling, over what its config says about each
/// project.
///
/// A run-level switch rather than a second way of naming projects: `--project`
/// already narrows the set, and what this is for is bisecting — turning the
/// poll on to see whether a suspect producer was the only thing wrong, or off
/// to see whether it was working at all — on a machine nobody wants to
/// redeploy to find out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Polling {
    /// Each project as its own `poll` key says.
    AsConfigured,
    Everything,
    Nothing,
}

impl Polling {
    fn asked_for(switch: &PollSwitch) -> Self {
        match (switch.poll, switch.no_poll) {
            (true, _) => Polling::Everything,
            (_, true) => Polling::Nothing,
            _ => Polling::AsConfigured,
        }
    }

    /// How this project is kept current, as the run has it.
    fn poll(self, project: &crate::config::Project) -> Poll {
        match self {
            Polling::AsConfigured => project.poll,
            Polling::Everything => Poll::Always,
            Polling::Nothing => Poll::Never,
        }
    }
}

/// Which of the configured projects this run reads, as the command line
/// said.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Reading {
    /// Nothing said: the project holding the directory `bdi` was started in,
    /// or every project where none holds it.
    WhereBdiWasStarted,
    /// `--all-projects`.
    EveryProject,
    /// `--project`, once for each.
    Named(Vec<String>),
}

impl Reading {
    fn asked_for(view: &ViewOptions) -> Self {
        if view.all_projects {
            Reading::EveryProject
        } else if view.projects.is_empty() {
            Reading::WhereBdiWasStarted
        } else {
            Reading::Named(view.projects.clone())
        }
    }
}

/// Where `bdi` was started and what its command line said — which, with the
/// config, is everything the read set is a function of.
struct Launch<'a> {
    cwd: &'a Path,
    reading: Reading,
    roots: &'a [String],
}

/// The config this run works to, and the file it came out of.
///
/// What settling the config left `bdi` unable to do travels on the config
/// itself rather than beside it, as a fact for the model to publish and the
/// view to make words of. That is what keeps the two mouths saying the same
/// thing: a fact carried beside the config reaches whichever of them the
/// caller hands it to, and only the screen is ever handed anything.
#[derive(Debug)]
struct Settled {
    config: Config,
    /// The config file to watch for edits, or nothing where none was read.
    read_from: Option<PathBuf>,
}

pub fn run() -> anyhow::Result<ExitCode> {
    let cli = Cli::parse();
    clock::stop_where_the_environment_says()?;
    if let Some(command) = cli.passing.as_ref().and_then(Passing::goes_on_running) {
        clock::refuse_to_stand_still_for(command)?;
    }

    let home = std::env::var_os("HOME").map(PathBuf::from);
    match &cli.passing {
        Some(Passing::Bd { project, asked }) => {
            return passed_to_bd(&expand_tilde(DEFAULT_CONFIG, home), project, asked);
        }
        Some(Passing::Read {
            project,
            config,
            read,
        }) => {
            let config = expand_tilde(config.as_deref().unwrap_or(DEFAULT_CONFIG), home);
            return read_for_the_caller(&config, project, &read.read());
        }
        Some(Passing::Watch { socket, config }) => {
            let config = expand_tilde(config.as_deref().unwrap_or(DEFAULT_CONFIG), home);
            return watch(socket.clone(), &config);
        }
        Some(Passing::Web {
            listen,
            allow_hosts,
            writes,
            config,
            view,
        }) => {
            let refused = web::refusals(view);
            if !refused.is_empty() {
                anyhow::bail!(
                    "bdi web refuses what it cannot honour:\n{}",
                    refused.join("\n")
                );
            }
            return web::web(
                config.as_deref(),
                home,
                listen.as_deref(),
                web::Hosts(allow_hosts.clone()),
                *writes,
                view,
            );
        }
        Some(Passing::Gates {
            config,
            listen,
            webhook_secret_file,
            socket,
            polling,
        }) => {
            let config = expand_tilde(config.as_deref().unwrap_or(DEFAULT_CONFIG), home);
            return gates::settle(
                &config,
                listen.as_deref(),
                webhook_secret_file.as_deref(),
                socket.clone(),
                Polling::asked_for(polling),
            );
        }
        None => {}
    }
    if cli.view.each_bead && cli.view.ready && !cli.view.beads.is_empty() {
        anyhow::bail!(
            "--beads with a bead named already lists the ready beads in its tree, \
             and --ready would list every tree's; leave out one or the other"
        );
    }
    let cwd = std::env::current_dir().context("finding the current directory")?;
    let launch = Launch {
        cwd: &cwd,
        reading: Reading::asked_for(&cli.view),
        roots: &cli.view.beads,
    };
    let Settled {
        config: mut cfg,
        read_from,
    } = named_config_or_wherever_bdi_was_run(cli.config.as_deref(), home, &launch)?;

    let filter = cli.view.filter();
    if cli.view.json {
        let mut snapshot = crate::app::run(
            &cfg,
            &*agents_for(&cfg, &RealRunner),
            &through_the_watcher(
                &cfg,
                where_this_machine_watches(&cfg).as_deref(),
                &bd::Cli::new(&RealRunner)
                    .waiting_at_most(cfg.bd.deadline())
                    .caching_environments(EnvironmentCache::here()),
            ),
            filter,
            clock::now(),
        );
        snapshot.narrow_to(&cfg.roots.named_beads());
        say_what_is_behind(&snapshot);
        print_document(&serde_json::to_string_pretty(&snapshot)?)?;
        return Ok(ExitCode::SUCCESS);
    }
    if cli.view.each_bead {
        let only = only_asked_for(&cli.view, &cfg)?;
        let snapshot = read_for_each_bead(
            &cfg,
            where_this_machine_watches(&cfg).as_deref(),
            &RealRunner,
            EnvironmentCache::here(),
            clock::now(),
        );
        say_what_is_behind(&snapshot);
        print_document(&beads_document(
            &snapshot,
            cli.view.ready,
            &cfg.roots.named_beads(),
            &only,
            cli.view.brief,
            &cfg.delivery,
        )?)?;
        return Ok(ExitCode::SUCCESS);
    }

    if !std::io::stdout().is_terminal() {
        eprintln!("bdi's view needs a terminal; re-run with --json");
        return Ok(ExitCode::from(NO_TERMINAL));
    }

    // The config the run starts on, kept back for the loop to be set up
    // from. The collector takes the other copy below and works to whatever
    // the reader writes after it, so this is the one that says what the
    // first frame draws.
    let started_on = cfg.clone();
    // Settled here, where the command line and the config are both in hand.
    // The socket is asked for once, so a config the reader writes later
    // cannot move it, and nothing below this line reads the path again.
    let watching_at = where_producers_find_this_run(&cli.view, &cfg);
    // Asked again whenever the reader writes a config, so the set of
    // projects that poll is the set the file names. The command line is what
    // it carries that a config cannot: `--poll` and `--no-poll` overrule
    // every project's own key, and they are settled here.
    let arms = arming(Polling::asked_for(&cli.view.polling));
    // Built before the config goes to the collector, and holding a copy of
    // it: what a re-read is compared against is the config this run is
    // working to, and after this line the collector owns the only other one.
    //
    // The file is read on the loop's own thread and what a re-read produces
    // goes behind the collector's seam — `drive::looked_at` is where that
    // split is decided and why.
    let reload = read_from.map(|path| {
        Reload::watching(
            path,
            CHECKED_EVERY,
            cfg.clone(),
            parses_as_launched(
                cwd.clone(),
                Reading::asked_for(&cli.view),
                cli.view.beads.clone(),
            ),
            clock::now(),
        )
    });
    let mut collection = crate::app::Collection::default();
    // Focused from the first collection, as the screen is.
    collection.focus_on(cfg.roots.named_beads());
    // Each project read through the watcher while one answers for it, and
    // read here while none does. Looked for again at the refresh interval,
    // which is as long as a project read here waits for its next poll.
    let (heard_from_the_watcher, from_the_watcher) = mpsc::channel();
    let watcher_at = where_this_machine_watches(&cfg);
    let reading = bd::Cli::new(&RealRunner)
        .waiting_at_most(cfg.bd.deadline())
        .caching_environments(EnvironmentCache::here());
    // The bead window's reads of a bead's comments take the same slots, so
    // the run as a whole stays within bd's bound.
    let commenting = bd::Cli::new(&RealRunner)
        .waiting_at_most(cfg.bd.deadline())
        .caching_environments(EnvironmentCache::here())
        .sharing_slots_with(&reading);
    let trackers = Arc::new(Through::staying(
        watcher_at.as_deref(),
        cfg.read().map(|project| project.name.as_str()),
        reading,
        ToAView(heard_from_the_watcher),
        cfg.tui.refresh(),
    ));
    let passing_on = Arc::clone(&trackers);
    let answering = Arc::clone(&trackers);
    let mut started = false;
    // One provider for the run, asked by the collection on its thread and by
    // the tail on another. Which one it is is chosen here and nowhere below.
    let agents: Arc<dyn Agents> = Arc::from(agents_for(&cfg, &RealRunner));
    let listing = Arc::clone(&agents);
    crate::tui::run(
        &started_on,
        filter,
        cli.view.ready,
        arms,
        agents,
        Hearing {
            watching_at,
            watcher_at,
            from_the_watcher,
            answered_for: Arc::new(move |project| answering.answers_for(project)),
            passing_on: Box::new(move |heard| passing_on.passes_on(heard.clone())),
        },
        Box::new(move |asked| match asked {
            // Nothing is drawn for a config the reader has written: what it
            // changes is what every read after it reads, and the loop asks
            // for one of those behind it.
            Asked::Reloaded(written) => {
                cfg = *written;
                None
            }
            Asked::Read(wanted) => {
                // A read of every project after the first is the reader
                // asking for one, and the watcher is the one to read. The
                // first is the run starting, which the watcher has already
                // read for.
                if wanted == Wanted::Everything && std::mem::replace(&mut started, true) {
                    trackers.asks_again();
                }
                let collected =
                    collection.collect(&cfg, &listing, &*trackers, &wanted, filter, clock::now());
                Some(collected.into())
            }
            Asked::Focused(focused) => {
                collection.told(focused);
                let redrawn = collection.redraw(&cfg, &listing, &*trackers, filter, clock::now());
                Some(redrawn.into())
            }
            Asked::Look => Some(collection.look(&cfg, &listing, &*trackers, filter, clock::now())),
        }),
        commenting,
        reload,
    )?;

    Ok(ExitCode::SUCCESS)
}

/// The agent provider a run reads: herdr, with the herdr app's terminals
/// beside its panes where the config has an `[hc]` table. Chosen once, when
/// the run starts.
fn agents_for<'r>(cfg: &Config, runner: &'r dyn Runner) -> Box<dyn Agents + 'r> {
    let herdr = herdr::Herdr::new(runner);
    match &cfg.hc {
        None => Box::new(herdr),
        Some(read) => Box::new(hc::WithHc::new(
            herdr,
            hc::Hc::new(runner, read.session_label.clone()),
        )),
    }
}

/// What `bdi --beads` lists each unfinished bead from: every tree, read
/// without the free text of finished beads, which the listing never shows.
/// The watcher is looked for at `watcher_at`, and nowhere where it is `None`.
fn read_for_each_bead(
    cfg: &Config,
    watcher_at: Option<&Path>,
    runner: &dyn Runner,
    cache: Option<EnvironmentCache>,
    now: DateTime<Utc>,
) -> Snapshot {
    crate::app::run(
        cfg,
        &*agents_for(cfg, runner),
        &Through::briefly_at(
            watcher_at,
            cfg.read().map(|project| project.name.as_str()),
            &bd::Cli::new(runner)
                .waiting_at_most(cfg.bd.deadline())
                .for_unfinished_work()
                .caching_environments(cache),
        )
        .catching_up(the_journals_head, CATCHING_UP_FOR),
        Filter::All,
        now,
    )
}

/// A reader that went before the document was written, as `jq` does when it
/// exits early, is not a failure: nobody is left to read it.
fn print_document(document: &str) -> std::io::Result<()> {
    match writeln!(std::io::stdout(), "{document}") {
        Err(gone) if gone.kind() == ErrorKind::BrokenPipe => Ok(()),
        written => written,
    }
}

/// Name on stderr each project whose rows are older than its last write, for
/// a reader who takes the document without looking at the list naming them.
fn say_what_is_behind(snapshot: &Snapshot) {
    if !snapshot.behind_the_journal.is_empty() {
        let said = crate::view::phrase::behind_the_journal(&snapshot.behind_the_journal);
        let _ = writeln!(std::io::stderr(), "bdi: {said}");
    }
}

/// What `bdi --beads` writes: the dependency trees of the beads `named`
/// where it names any, or else every unfinished bead, or under `--ready`
/// the beads the ready list draws, in its order, each kept as `only` says
/// and without its description where `brief`. A dependency tree says which
/// beads are delivered or in delivery as `delivery` marks them.
fn beads_document(
    snapshot: &Snapshot,
    ready: bool,
    named: &[BeadKey],
    only: &Only,
    brief: bool,
    delivery: &Delivery,
) -> serde_json::Result<String> {
    if !named.is_empty() {
        serde_json::to_string_pretty(&DependencyListing::of(
            snapshot, named, only, brief, delivery,
        ))
    } else if ready {
        serde_json::to_string_pretty(&ReadyListing::of(
            snapshot,
            ready_list(snapshot),
            only,
            brief,
        ))
    } else {
        serde_json::to_string_pretty(&Listing::of(snapshot, only, brief))
    }
}

/// Which beads `bdi --beads` keeps, as its command line narrows them.
fn only_asked_for(view: &ViewOptions, cfg: &Config) -> anyhow::Result<Only> {
    Ok(Only {
        labels: view
            .labels
            .iter()
            .map(|label| label.trim())
            .filter(|label| !label.is_empty())
            .map(str::to_string)
            .collect(),
        issue_type: view.issue_type.clone(),
        assignee: view.assignee.clone(),
        beneath: view
            .parent
            .as_deref()
            .map(|named| cfg.bead_read(named))
            .transpose()?,
    })
}

/// The trackers a run that reads once is read through: the watcher's
/// answers where one is running at `watcher_at` and answers, and `own` where
/// it does not.
fn through_the_watcher<O: Trackers>(cfg: &Config, watcher_at: Option<&Path>, own: O) -> Through<O> {
    Through::watcher_at(
        watcher_at,
        cfg.read().map(|project| project.name.as_str()),
        own,
    )
    .catching_up(the_journals_head, CATCHING_UP_FOR)
}

/// How long a run that reads once waits for the watcher to have read each
/// project as far as its journal reached, before taking the project as the
/// watcher last read it and saying so. A watcher following the project's
/// stream has usually caught up within a few seconds of a write.
const CATCHING_UP_FOR: Duration = Duration::from_secs(15);

/// How long the project's bd serve has to say where its journal ends.
const SAYING_THE_HEAD_WITHIN: Duration = Duration::from_secs(2);

/// Where `project`'s journal ends, as its bd serve says, where its config
/// names one.
fn the_journals_head(project: &Project) -> Option<u64> {
    stream::head_within(project.serve?, SAYING_THE_HEAD_WITHIN)
}

/// Where `bdi` run on this machine looks for `bdi watch`.
fn where_this_machine_watches(cfg: &Config) -> Option<PathBuf> {
    changes::where_the_watcher_is(cfg.watcher.socket.clone())
}

/// The projects `cfg` reads, each armed to poll as `polling` says.
fn arming(polling: Polling) -> Arming {
    Box::new(move |cfg: &Config| {
        cfg.read()
            .map(|project| {
                Armed::as_poll_says(
                    project.name.clone(),
                    polling.poll(project),
                    cfg.tui.refresh(),
                )
                .lapsing_after(cfg.changes.covered_for())
            })
            .collect()
    })
}

/// `bdi watch`: every configured project read and held until a signal says
/// stop, with each project's bd serve stream followed where its entry names
/// one, and producers' reports taken on the watcher's own socket.
///
/// The config is read once. Replacing what the watcher reads is a restart.
fn watch(socket: Option<PathBuf>, config: &Path) -> anyhow::Result<ExitCode> {
    allocate_from_one_arena();
    if let Err(why) = raise_the_open_files_limit() {
        eprintln!("bdi watch keeps the open-files limit it was started with: {why}");
    }
    let cwd = std::env::current_dir().context("finding the current directory")?;
    let cfg = read_config(
        &RealRunner,
        config,
        &Launch {
            cwd: &cwd,
            reading: Reading::EveryProject,
            roots: &[],
        },
    )?
    .config;
    // Taken before the socket, so a signal from here on removes it.
    let mut asked_to_stop = Signals::new([SIGHUP, SIGINT, SIGTERM])
        .context("asking to be told about the signals that would otherwise kill bdi")?;
    let arms = arming(Polling::AsConfigured);
    let armed = arms(&cfg);
    let projects: Vec<String> = armed
        .iter()
        .map(|project| project.project().to_string())
        .collect();
    let reported = changes::Reported::watching(projects.clone());
    let held = Arc::new(Mutex::new(Hold::reading(cfg.read().map(|project| {
        (
            project.name.clone(),
            project.reach(),
            project.events_journal,
        )
    }))));
    let (heard_by, heard) = mpsc::channel();
    for project in cfg.read() {
        if let Some(serving) = project.serve {
            let (project, report) = (project.name.clone(), heard_by.clone());
            std::thread::spawn(move || {
                stream::follow(&project, serving, &report, stream::BD_SERVE)
            });
        }
    }
    let at = changes::where_the_watcher_is(socket.or_else(|| cfg.watcher.socket.clone()));
    let serving = (Arc::clone(&held), reported.clone());
    let producing = heard_by.clone();
    // Held, not discarded: the socket comes off the filesystem when this
    // returns.
    let _socket = match changes::serve(
        at.clone(),
        move |connection| {
            let (held, reported) = &serving;
            serve(connection, held, reported, &heard_by);
        },
        not_taking_connections("bdi watch", at.clone().unwrap_or_default()),
    ) {
        Ok(socket) => socket,
        Err(refused) => {
            eprintln!(
                "bdi watch cannot start: {}",
                socket_refused(&refused, "bdi watch", CHOOSING_THE_WATCHERS_SOCKET)
            );
            return Ok(ExitCode::FAILURE);
        }
    };
    // Every view reads through the watcher, so a change pushed to the socket
    // a view would watch is one the watcher has to hear, whichever started
    // first. Held, as the watcher's own socket is. Where the two are one
    // path, the watcher's socket already hears producers.
    let views_at = changes::where_writers_find_bdi(cfg.changes.socket.clone())
        .filter(|views_at| !_socket.is_at(views_at));
    let watcher_at = at.unwrap_or_default();
    let not_taking_producers =
        not_taking_connections("bdi watch", views_at.clone().unwrap_or_default());
    let _changes = changes::keep(
        views_at,
        &reported,
        producing,
        CHANGES_TAKEN_BACK_EVERY,
        _socket.still_held(),
        move |refused| {
            eprintln!(
                "bdi watch hears producers only on {}: {}",
                watcher_at.display(),
                socket_refused(refused, "bdi watch", CHOOSING_THE_VIEWS_SOCKET)
            );
        },
        not_taking_producers,
    );

    let reading = crate::app::Reading::of(armed, reported).unread(armed_unread(&arms, &cfg));
    let trackers = bd::Cli::new(&RealRunner)
        .waiting_at_most(cfg.bd.deadline())
        .reading_journals()
        .caching_environments(EnvironmentCache::here());
    let watching = Watching::new(cfg, Arc::new(trackers));
    let mut source = ReadingTrackers::for_a_run(watching, heard, reading);
    std::thread::spawn(move || {
        let log = watcher_log();
        hold(&mut source, &held, &mut |project, failure| {
            let line = crate::view::phrase::tracker_reached(project, failure);
            let _ = log.try_send(format!("bdi watch: {line}"));
        });
    });

    asked_to_stop.forever().next();
    Ok(ExitCode::SUCCESS)
}

/// The most lines the watcher's log holds unwritten. Past it a line is lost
/// rather than wait, since the log is written while the watcher holds what
/// every consumer reads.
const LOG_LINES_UNWRITTEN: usize = 64;

/// Where the watcher sends a line for its stderr. A thread of its own writes
/// each one, so a supervisor that stops reading stderr, or closes it, costs
/// lines and never stops the watcher.
fn watcher_log() -> mpsc::SyncSender<String> {
    let (log, logged) = mpsc::sync_channel::<String>(LOG_LINES_UNWRITTEN);
    std::thread::spawn(move || {
        for line in logged {
            let _ = writeln!(std::io::stderr(), "{line}");
        }
    });
    log
}

/// Why a socket `holder` takes reports on could not be opened, and what to
/// do about it, where `choose` says how its path is chosen.
fn socket_refused(refused: &changes::Refused, holder: &str, choose: &str) -> String {
    use changes::Refused;
    match refused {
        Refused::NoRuntimeDirectory => format!("this session has no XDG_RUNTIME_DIR to put the socket in; choose a path {choose}"),
        Refused::AlreadyWatching(at) => format!(
            "another {holder} is running on {}",
            at.display()
        ),
        Refused::NotASocket(at) => format!(
            "{} is not a socket, so bdi will not use it; choose another path {choose}",
            at.display()
        ),
        Refused::NameOthersMayTake(directory) => format!(
            "other users may take a name in {}, so a socket under it is not bdi's alone; choose a path outside it {choose}",
            directory.display()
        ),
        Refused::Unopenable(at, error) => format!("{} could not be opened: {error}", at.display()),
    }
}

/// What `holder` says each time the socket at `at` starts failing to take
/// connections. Nothing else would say it: a writer whose connection is never
/// taken has nobody to ask why.
fn not_taking_connections(
    holder: &'static str,
    at: PathBuf,
) -> impl Fn(changes::Taking<'_>) + Send + Sync + 'static {
    not_taking_connections_into(StderrUnlocked, holder, at)
}

/// Stderr written through its descriptor rather than through `Stderr`, which
/// holds a lock across each write that every other line said on stderr waits
/// for. A write waiting on a pipe nobody reads then holds none of them.
struct StderrUnlocked;

impl Write for StderrUnlocked {
    fn write(&mut self, said: &[u8]) -> std::io::Result<usize> {
        // SAFETY: `said` is readable for its whole length, and a write to a
        // descriptor that is not open fails rather than touching memory.
        let written = unsafe { libc::write(libc::STDERR_FILENO, said.as_ptr().cast(), said.len()) };
        usize::try_from(written).map_err(|_| std::io::Error::last_os_error())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The same, said into `out`.
fn not_taking_connections_into(
    mut out: impl Write + Send + 'static,
    holder: &'static str,
    at: PathBuf,
) -> impl Fn(changes::Taking<'_>) + Send + Sync + 'static {
    // A write to stderr can fail or wait for ever, and the accept loop doing
    // the telling has to go on trying either way. So a thread of its own
    // writes, and a report is dropped while another still waits to be written.
    let (telling, told) = std::sync::mpsc::sync_channel::<String>(1);
    std::thread::spawn(move || {
        for report in told {
            let _ = out.write_all(report.as_bytes());
        }
    });
    move |taking| {
        let changes::Taking::Stopped(why) = taking else {
            return;
        };
        let _ = telling.try_send(format!(
            "{holder} cannot take connections on {}, and keeps trying: {why}\n",
            at.display()
        ));
    }
}

/// How the path of the watcher's own socket is chosen.
const CHOOSING_THE_WATCHERS_SOCKET: &str =
    "with --socket, or with socket under [watcher] in the config";

/// How the path of the socket views watch is chosen. `bdi watch`'s
/// `--socket` names its own socket and not this one.
const CHOOSING_THE_VIEWS_SOCKET: &str = "with socket under [changes] in the config";

/// How soon the watcher takes back the socket views watch once something
/// else has taken its name, which an older view does as it exits.
const CHANGES_TAKEN_BACK_EVERY: Duration = Duration::from_secs(2);

/// `bdi bd`: bd run against `project`'s tracker on the terminal `bdi` was
/// run on, and exiting as bd exits.
///
/// The config is always the one in its usual place. A `--config` later on
/// the line could name a project of the same name somewhere else, and the
/// project coming first is what a permission rule limiting a seat to one
/// relies on.
fn passed_to_bd(config: &Path, project: &str, asked: &[String]) -> anyhow::Result<ExitCode> {
    let (cfg, project) = the_configured_project(config, project)?;
    let exited = bd::make(
        &RealRunner,
        &project,
        asked,
        &cfg.writable_metadata(),
        None,
        where_this_machine_watches(&cfg).as_deref(),
        |argv, env| Ok(run::handed_over("bd", argv, Some(&project.path), env)?),
        ExitStatus::success,
    )?;
    Ok(exited_as(exited))
}

/// `bdi read`: bd run on `bdi`'s own stdout and stderr, so its JSON and its
/// error reach the caller as bd wrote them, and its exit is `bdi`'s.
fn read_for_the_caller(
    config: &Path,
    project: &str,
    read: &reads::Read,
) -> anyhow::Result<ExitCode> {
    let (_, project) = the_configured_project(config, project)?;
    let exited = reads::read(&RealRunner, &project, read, |argv, env| {
        Ok(run::handed_over("bd", argv, Some(&project.path), env)?)
    })?;
    Ok(exited_as(exited))
}

/// The config at `config`, and the project in it named `project`, for a
/// command run against that one project's tracker on a caller's behalf.
///
/// The caller's own choice of tracker is forgotten here, so that nothing but
/// the project named can say which tracker bd reaches.
fn the_configured_project(config: &Path, project: &str) -> anyhow::Result<(Config, Project)> {
    let text = std::fs::read_to_string(config)
        .with_context(|| format!("reading the config at {}", config.display()))?;
    let cfg = Config::from_toml(&text)?
        .keeping_trackers_in(environment::trackers_kept_here().as_deref())?;
    let Some(named) = cfg.projects.iter().find(|p| p.name == project).cloned() else {
        anyhow::bail!(
            "{project} is not a project the config at {} names",
            config.display()
        );
    };
    environment::forget_the_callers_tracker();
    Ok((cfg, named))
}

/// `bdi`'s exit for a bd that exited `exited`.
fn exited_as(exited: ExitStatus) -> ExitCode {
    exited
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from)
}

/// A path the user named is read as written: a config that is not there is an
/// error, never a reason to look somewhere else.
///
/// The path comes back beside the config because it is the file the run goes
/// on looking at, and this is where which file that is gets settled.
fn read_config(runner: &dyn Runner, path: &Path, launch: &Launch<'_>) -> anyhow::Result<Settled> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading the config at {}", path.display()))?;
    Ok(Settled {
        config: config_for_this_run(
            &text,
            runner,
            launch,
            environment::trackers_kept_here().as_deref(),
        )?,
        read_from: Some(path.to_path_buf()),
    })
}

/// A config file's text, as the config this run reads: scoped, holding the
/// roots the command line names, and with each project read knowing its
/// working trees. The file says where a project is; git says where else the
/// same project is, because a seat working in a linked worktree is working
/// in the project.
///
/// In that order. The scope is settled before git is asked where each
/// project is worked, because asking is a `git worktree list` in the
/// project's own directory — a project the run left out would otherwise
/// still be gone to, which is the gathering scoping exists to avoid. The
/// roots come between, because one under a project the directory left out
/// widens the scope, and the project it brought in is asked like any other.
/// The whole config is parsed first either way: what `[roots.explicit]` is
/// checked against is the config as written, not the part of it this run
/// reads.
///
/// A project on a server is read in the directory kept for its database
/// under `trackers_kept_in`.
fn config_for_this_run(
    text: &str,
    runner: &dyn Runner,
    launch: &Launch<'_>,
    trackers_kept_in: Option<&Path>,
) -> anyhow::Result<Config> {
    let cfg = Config::from_toml(text)?.keeping_trackers_in(trackers_kept_in)?;
    let cfg = scoped(cfg, runner, launch)?.with_roots_named_on_the_command_line(launch.roots)?;
    Ok(discovery::with_the_working_trees_git_lists(cfg, runner))
}

/// A config file's text as the config this run reads, read as the one it
/// started on was: from `cwd`, scoped as `reading` says, and holding the
/// `roots` its command line names.
fn parses_as_launched(cwd: PathBuf, reading: Reading, roots: Vec<String>) -> Parses {
    Box::new(move |text| {
        config_for_this_run(
            text,
            &RealRunner,
            &Launch {
                cwd: &cwd,
                reading: reading.clone(),
                roots: &roots,
            },
            environment::trackers_kept_here().as_deref(),
        )
    })
}

/// The config scoped as the command line said, or as the directory says
/// where it said nothing.
fn scoped(cfg: Config, runner: &dyn Runner, launch: &Launch<'_>) -> anyhow::Result<Config> {
    match &launch.reading {
        Reading::Named(names) => cfg.scoped_to(names),
        Reading::EveryProject => Ok(cfg),
        Reading::WhereBdiWasStarted => {
            Ok(discovery::scoped_to_the_directory(cfg, runner, launch.cwd))
        }
    }
}

/// The config at the path the command line `named`, or where it named none,
/// the one found where bdi looks or the repository bdi was run in.
fn named_config_or_wherever_bdi_was_run(
    named: Option<&str>,
    home: Option<PathBuf>,
    launch: &Launch<'_>,
) -> anyhow::Result<Settled> {
    match named {
        Some(named) => read_config(&RealRunner, &expand_tilde(named, home), launch),
        None => config_for_wherever_bdi_was_run(
            &RealRunner,
            &expand_tilde(DEFAULT_CONFIG, home),
            launch,
        ),
    }
}

/// The config, or — where there is no config file at all — the repository the
/// current directory sits in. Only an absent file falls back; one that is
/// there and will not open is still an error.
///
/// The one project discovery finds is everything there is, so the directory
/// has nothing to choose between and the run reads it as everything: a
/// `--project` naming something else is still refused, and a `--project`
/// naming it is still obeyed.
fn config_for_wherever_bdi_was_run(
    runner: &dyn Runner,
    path: &Path,
    launch: &Launch<'_>,
) -> anyhow::Result<Settled> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Settled {
            config: config_for_this_run(
                &text,
                runner,
                launch,
                environment::trackers_kept_here().as_deref(),
            )?,
            read_from: Some(path.to_path_buf()),
        }),
        Err(absent) if absent.kind() == ErrorKind::NotFound => {
            let named = std::env::var(PROJECT_IN_THE_ENVIRONMENT).ok();
            let discovered =
                discovery::from_the_current_directory(runner, launch.cwd, named.as_deref())
                    .with_context(|| {
                        format!(
                            "there is no config at {}, so bdi read the current directory",
                            path.display()
                        )
                    })?;
            let cfg = match &launch.reading {
                Reading::Named(names) => discovered.scoped_to(names)?,
                Reading::EveryProject | Reading::WhereBdiWasStarted => discovered,
            };
            // No file, so nothing to look at again. A config file written
            // while this run is going is a config file this run never read,
            // and what it says about scope, roots and where each project is
            // worked was settled against a directory rather than against it.
            Ok(Settled {
                config: cfg.with_roots_named_on_the_command_line(launch.roots)?,
                read_from: None,
            })
        }
        Err(unreadable) => {
            Err(unreadable).with_context(|| format!("reading the config at {}", path.display()))
        }
    }
}

/// `address` as written, refused where it has no port. Whether the rest of it
/// can be listened on is the system's to say, since it may be a host name.
fn an_address_with_a_port(address: &str) -> Result<String, String> {
    let bare_ipv6 = address.parse::<std::net::Ipv6Addr>().is_ok();
    match address.rsplit_once(':') {
        Some((_, port)) if !bare_ipv6 && !port.is_empty() && !port.ends_with(']') => {
            Ok(address.to_string())
        }
        _ => Err(
            "the port is missing; write it after the address and a colon, as in 127.0.0.1:8000"
                .to_string(),
        ),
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
    use std::collections::BTreeMap;
    use std::sync::mpsc;
    use std::time::Duration;

    /// A stderr that refuses its first write, as a full disk does, and hands
    /// on what it is given after that.
    struct RefusingOnce {
        refused: Option<mpsc::Sender<()>>,
        written: mpsc::Sender<Vec<u8>>,
    }

    impl Write for RefusingOnce {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if let Some(refused) = self.refused.take() {
                refused.send(()).expect("the test is listening");
                return Err(std::io::Error::from_raw_os_error(libc::ENOSPC));
            }
            self.written
                .send(bytes.to_vec())
                .expect("the test is listening");
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_report_after_one_stderr_refused_is_still_written() {
        let (refusing, refused) = mpsc::channel();
        let (writing, written) = mpsc::channel();
        let telling = not_taking_connections_into(
            RefusingOnce {
                refused: Some(refusing),
                written: writing,
            },
            "bdi watch",
            PathBuf::from("/run/user/1000/bdi/watcher.sock"),
        );
        let out_of_descriptors = std::io::Error::from_raw_os_error(libc::EMFILE);

        telling(changes::Taking::Stopped(&out_of_descriptors));
        refused
            .recv_timeout(Duration::from_secs(10))
            .expect("the first report is tried");
        telling(changes::Taking::Stopped(&out_of_descriptors));

        let said: Vec<u8> =
            std::iter::from_fn(|| written.recv_timeout(Duration::from_secs(1)).ok())
                .flatten()
                .collect();
        assert_eq!(
            String::from_utf8(said).expect("the report is text"),
            format!(
                "bdi watch cannot take connections on /run/user/1000/bdi/watcher.sock, \
                 and keeps trying: {out_of_descriptors}\n"
            )
        );
    }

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

    /// A run started in `cwd` with no flag about which projects to read and
    /// no root named, which is how one `bdi` per desktop is started.
    fn started_in(cwd: &'static str) -> Launch<'static> {
        Launch {
            cwd: Path::new(cwd),
            reading: Reading::WhereBdiWasStarted,
            roots: &[],
        }
    }

    /// A run started somewhere no configured project holds, asking for
    /// every project, for the tests that are not about scoping.
    fn every_project() -> Launch<'static> {
        Launch {
            reading: Reading::EveryProject,
            ..started_in("/home/elsewhere")
        }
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
            &started_in("/srv/work/dunwich/src"),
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
            &started_in("/tmp/seat-a/wt/src"),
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

    /// `--all-projects` is the opt-out: the session watching everything from
    /// one project's checkout runs it, and the directory is not consulted.
    #[test]
    fn all_projects_reads_every_configured_project_wherever_bdi_was_started() {
        let runner = two_repositories();

        let cfg = config_for_this_run(
            TWO_PROJECTS,
            &runner,
            &Launch {
                reading: Reading::EveryProject,
                ..started_in("/srv/work/dunwich/src")
            },
            None,
        )
        .expect("the config is ours to read");

        assert_eq!(read_by(&cfg), ["dunwich", "ferry"]);
        assert_eq!(cfg.scope, Scope::Everything);
        assert!(
            !directories_entered(&runner).contains(&Some(PathBuf::from("/srv/work/dunwich/src"))),
            "the directory was consulted when the command line had already decided"
        );
    }

    /// `--project` stays the way to ask for a different project, or two,
    /// from anywhere: it outranks the directory, and the directory is not
    /// consulted.
    #[test]
    fn an_explicit_project_outranks_the_directory() {
        let runner = never_entering("/srv/work/dunwich", two_repositories());

        let cfg = config_for_this_run(
            TWO_PROJECTS,
            &runner,
            &Launch {
                reading: Reading::Named(vec!["ferry".to_string()]),
                ..started_in("/srv/work/dunwich/src")
            },
            None,
        )
        .expect("the config is ours to read");

        assert_eq!(read_by(&cfg), ["ferry"]);
        assert_eq!(cfg.scope, Scope::Asked(vec!["ferry".to_string()]));
    }

    /// `bdi ferry:fer-1` from dunwich's desktop reads both. The widening
    /// happens before git is asked where each project is worked, so the
    /// project a root brought in learns its working trees like any other.
    #[test]
    fn a_root_under_a_project_the_directory_left_out_widens_the_read_set() {
        let runner = two_repositories();

        let cfg = config_for_this_run(
            TWO_PROJECTS,
            &runner,
            &Launch {
                roots: &["ferry:fer-1".to_string()],
                ..started_in("/srv/work/dunwich/src")
            },
            None,
        )
        .expect("a root elsewhere widens a scope the directory chose");

        assert_eq!(read_by(&cfg), ["dunwich", "ferry"]);
        assert_eq!(
            cfg.roots.named_on_the_command_line,
            BTreeMap::from([("ferry".to_string(), vec!["fer-1".to_string()])])
        );
        assert!(
            directories_entered(&runner).contains(&Some(PathBuf::from("/srv/work/ferry"))),
            "ferry is read now, so git was asked where it is worked"
        );
    }

    /// The same root against a scope the reader typed is a contradiction
    /// inside one command line, and stays refused.
    #[test]
    fn a_root_under_a_project_an_explicit_scope_left_out_is_still_refused() {
        let runner = never_entering("/srv/work/ferry", two_repositories());

        let refused = config_for_this_run(
            TWO_PROJECTS,
            &runner,
            &Launch {
                reading: Reading::Named(vec!["dunwich".to_string()]),
                roots: &["ferry:fer-1".to_string()],
                ..started_in("/srv/work/dunwich/src")
            },
            None,
        )
        .expect_err("asking for ferry's root and asking not to read ferry");

        assert!(format!("{refused:#}").contains("ferry"), "got: {refused:#}");
    }

    /// A bare id belongs to the one project being read, so `bdi dun-7` from
    /// dunwich's checkout needs no project name however many the config
    /// names.
    #[test]
    fn a_bare_root_belongs_to_the_project_the_directory_chose() {
        let runner = never_entering("/srv/work/ferry", two_repositories());

        let cfg = config_for_this_run(
            TWO_PROJECTS,
            &runner,
            &Launch {
                roots: &["dun-7".to_string()],
                ..started_in("/srv/work/dunwich/src")
            },
            None,
        )
        .expect("the directory leaves only dunwich");

        assert_eq!(
            cfg.roots.named_on_the_command_line,
            BTreeMap::from([("dunwich".to_string(), vec!["dun-7".to_string()])])
        );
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
            config_for_wherever_bdi_was_run(&runner, &absent, &started_in("/srv/work/dunwich/src"))
                .expect("the directory is a project")
                .config;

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

    /// A config file is where a project is written down, and nothing written
    /// down can say where the seats are. Both ways of reading one ask git.
    #[test]
    fn a_config_the_command_line_names_learns_its_working_trees() {
        let path = a_config_file("named-config");

        let cfg = read_config(&ARepositoryWorkedInTwoPlaces, &path, &every_project())
            .expect("the config is ours to read")
            .config;

        assert_eq!(
            cfg.projects[0].worktrees,
            vec![
                PathBuf::from("/srv/work/dunwich"),
                PathBuf::from("/tmp/seat-a/wt"),
            ]
        );

        std::fs::remove_file(&path).expect("the file is ours to remove");
    }

    #[test]
    fn the_config_found_where_bdi_looks_learns_its_working_trees() {
        let path = a_config_file("default-config");

        let cfg =
            config_for_wherever_bdi_was_run(&ARepositoryWorkedInTwoPlaces, &path, &every_project())
                .expect("the config is ours to read")
                .config;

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
            &every_project(),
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

        config_for_this_run(
            TWO_PROJECTS,
            &runner,
            &Launch {
                reading: Reading::Named(vec!["dunwich".to_string()]),
                ..every_project()
            },
            None,
        )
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
            &every_project(),
            Some(Path::new("/srv/kept/trackers")),
        )
        .expect("the config is ours to read");

        assert_eq!(
            directories_entered(&runner),
            [Some(PathBuf::from("/srv/work/dunwich"))]
        );
        assert_eq!(
            cfg.projects[0].path,
            PathBuf::from("/srv/kept/trackers/arkham")
        );
    }

    /// A run with no config file at all still has a scope to honour. The
    /// project it discovers is one project, so a scope naming a different one
    /// selects nothing and is refused — rather than starting on the project
    /// the reader did not ask for, which is what a scope the fallback ignored
    /// would do.
    #[test]
    fn a_scope_naming_no_discovered_project_is_refused_with_no_config_file() {
        let absent = std::env::temp_dir().join(format!("bdi-absent-{}.toml", std::process::id()));
        let runner = FakeRunner::default()
            .with("bd where --json", "{}")
            .with("git rev-parse --show-toplevel", "/srv/work/dunwich")
            .with("git worktree list --porcelain", A_WORKTREE_PER_SEAT)
            .with("git remote -v", "")
            .with("git remote get-url origin", "git@host:owner/dunwich.git");

        let refused = config_for_wherever_bdi_was_run(
            &runner,
            &absent,
            &Launch {
                reading: Reading::Named(vec!["nothing-of-the-sort".to_string()]),
                ..started_in("/srv/work/dunwich")
            },
        )
        .expect_err("the scope names no project the current directory is in");

        assert!(
            format!("{refused:#}").contains("nothing-of-the-sort"),
            "got: {refused:#}"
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
             is doing beside the bead it works. It also watches beads for whatever \
             waits on them, and settles beads that wait on GitHub."
        );
    }

    /// Everything after the project is bd's to be checked, so nothing there
    /// is read as one of bdi's own options.
    #[test]
    fn everything_after_the_project_is_handed_on_as_written() {
        let cli = Cli::parse_from([
            "bdi", "bd", "dunwich", "human", "respond", "dun-7", "--config", "x", "-r", "yes",
        ]);

        let Some(Passing::Bd { project, asked }) = cli.passing else {
            panic!("bdi bd is the pass-through");
        };
        assert_eq!(project, "dunwich");
        assert_eq!(
            asked,
            ["human", "respond", "dun-7", "--config", "x", "-r", "yes"]
        );
        assert_eq!(cli.config, None);
    }

    #[test]
    fn no_config_is_named_unless_one_is_asked_for() {
        assert_eq!(Cli::parse_from(["bdi"]).config, None);
    }

    #[test]
    fn a_config_named_on_the_command_line_is_taken_as_written() {
        let cli = Cli::parse_from(["bdi", "--config", "/etc/beady-eye.toml"]);

        assert_eq!(cli.config.as_deref(), Some("/etc/beady-eye.toml"));
    }

    #[test]
    fn bead_ids_are_taken_as_arguments() {
        let cli = Cli::parse_from(["bdi", "dun-7", "ferry:fer-9", "--json"]);

        assert_eq!(cli.view.beads, ["dun-7", "ferry:fer-9"]);
        assert!(cli.view.json);
    }

    #[test]
    fn the_projects_to_draw_are_taken_as_a_repeatable_option() {
        let cli = Cli::parse_from(["bdi", "--project", "dunwich", "--project", "ferry"]);

        assert_eq!(cli.view.projects, ["dunwich", "ferry"]);
    }

    #[test]
    fn no_project_is_named_unless_one_is_asked_for() {
        assert!(Cli::parse_from(["bdi"]).view.projects.is_empty());
    }

    /// The run says nothing about which projects to read unless it is asked
    /// to, and the directory then decides.
    #[test]
    fn a_run_that_names_no_project_leaves_it_to_the_directory() {
        assert_eq!(
            Reading::asked_for(&Cli::parse_from(["bdi"]).view),
            Reading::WhereBdiWasStarted
        );
    }

    #[test]
    fn a_run_can_ask_for_every_project_or_name_the_ones_it_wants() {
        assert_eq!(
            Reading::asked_for(&Cli::parse_from(["bdi", "--all-projects"]).view),
            Reading::EveryProject
        );
        assert_eq!(
            Reading::asked_for(&Cli::parse_from(["bdi", "--project", "ferry"]).view),
            Reading::Named(vec!["ferry".to_string()])
        );
    }

    /// Every project and only these is a command line that contradicts
    /// itself, and clap says so rather than one of them quietly winning.
    #[test]
    fn a_run_cannot_ask_for_every_project_and_name_only_some() {
        assert!(Cli::try_parse_from(["bdi", "--all-projects", "--project", "ferry"]).is_err());
    }

    /// `--all` is the view filter — every tree, including those with no
    /// live agent — and keeps that meaning; reading every project is a
    /// different flag.
    #[test]
    fn all_is_the_filter_and_not_the_read_set() {
        let cli = Cli::parse_from(["bdi", "--all"]);

        assert!(cli.view.all);
        assert_eq!(Reading::asked_for(&cli.view), Reading::WhereBdiWasStarted);
    }

    /// `--beads` is a document of its own rather than a way of drawing the
    /// forest, so the forest's options contradict it.
    #[test]
    fn beads_stands_apart_from_the_forests_options() {
        assert!(Cli::parse_from(["bdi", "--beads"]).view.each_bead);
        for forest in [&["--json"][..], &["--all"]] {
            let asked = [&["bdi", "--beads"][..], forest].concat();
            assert!(
                Cli::try_parse_from(asked).is_err(),
                "--beads with {forest:?} was taken"
            );
        }
    }

    /// A bead named beside `--beads` is the bead whose dependency tree it
    /// lists.
    #[test]
    fn beads_takes_the_beads_whose_dependencies_it_lists() {
        let cli = Cli::parse_from(["bdi", "--beads", "dun-7", "ferry:fer-9"]);
        assert!(cli.view.each_bead);
        assert_eq!(cli.view.beads, ["dun-7", "ferry:fer-9"]);
    }

    /// `--ready` is where the view starts, and a bead named beside it roots
    /// the list. The snapshot document contradicts it, and `--beads` takes
    /// it to list the ready list's beads.
    #[test]
    fn ready_starts_the_view_or_narrows_the_beads_document() {
        assert!(Cli::parse_from(["bdi", "--ready", "dun-7"]).view.ready);
        assert!(Cli::parse_from(["bdi", "--ready", "--all"]).view.ready);
        let listed = Cli::parse_from(["bdi", "--beads", "--ready"]);
        assert!(listed.view.each_bead && listed.view.ready);
        assert!(Cli::try_parse_from(["bdi", "--ready", "--json"]).is_err());
    }

    /// The run says nothing about polling unless it is asked to, and each
    /// project is then read as its own config key says.
    #[test]
    fn a_run_that_says_nothing_about_polling_leaves_it_to_the_config() {
        assert_eq!(the_view_polls(&[]), Polling::AsConfigured);
        assert_eq!(bdi_gates_polls(&[]), Polling::AsConfigured);
    }

    #[test]
    fn a_run_can_turn_the_poll_on_or_off_for_every_project() {
        assert_eq!(the_view_polls(&["--poll"]), Polling::Everything);
        assert_eq!(the_view_polls(&["--no-poll"]), Polling::Nothing);
        assert_eq!(bdi_gates_polls(&["--poll"]), Polling::Everything);
        assert_eq!(bdi_gates_polls(&["--no-poll"]), Polling::Nothing);
    }

    /// Asking for both is a command line that contradicts itself, and clap
    /// says so rather than one of them quietly winning.
    #[test]
    fn a_run_cannot_ask_for_the_poll_and_against_it_at_once() {
        assert!(Cli::try_parse_from(["bdi", "--poll", "--no-poll"]).is_err());
        assert!(Cli::try_parse_from(["bdi", "gates", "--poll", "--no-poll"]).is_err());
    }

    /// `bdi watch` reads every project as its config says, so a switch it
    /// would ignore is refused rather than taken.
    #[test]
    fn bdi_watch_takes_no_poll_switch() {
        assert!(Cli::try_parse_from(["bdi", "watch", "--poll"]).is_err());
    }

    /// Each of the view's arguments `bdi web` refuses, alone on its command
    /// line, and the one refusal it is given.
    const REFUSED_BY_BDI_WEB: &[(&[&str], &str)] = &[
        (&["--json"], "--json: bdi web serves a page rather than printing the snapshot"),
        (&["--beads"], "--beads: bdi web serves a page rather than printing each bead"),
        (&["--label", "human"], "--label: it narrows what --beads prints, and bdi web serves a page rather than printing"),
        (&["--type", "bug"], "--type: it narrows what --beads prints, and bdi web serves a page rather than printing"),
        (&["--assignee", "alex"], "--assignee: it narrows what --beads prints, and bdi web serves a page rather than printing"),
        (&["--parent", "dun-7"], "--parent: it narrows what --beads prints, and bdi web serves a page rather than printing"),
        (&["--brief"], "--brief: it narrows what --beads prints, and bdi web serves a page rather than printing"),
    ];

    /// Each of the view's arguments `bdi web` takes, alone on its command
    /// line.
    const HONOURED_BY_BDI_WEB: &[&[&str]] = &[
        &["--config", "/etc/beady-eye.toml"],
        &["--project", "ferry"],
        &["--all-projects"],
        &["--all"],
        &["--ready"],
        &["dun-7"],
        &["--poll"],
        &["--no-poll"],
        &["--socket", "/run/bdi.sock"],
    ];

    fn bdi_web(args: &[&str]) -> Cli {
        Cli::try_parse_from(["bdi", "web", "--listen", "127.0.0.1:0"].iter().chain(args))
            .unwrap_or_else(|error| panic!("bdi web did not parse {args:?}: {error}"))
    }

    fn web_view(cli: &Cli) -> &ViewOptions {
        let Some(Passing::Web { view, .. }) = &cli.passing else {
            panic!("bdi web parsed as something else");
        };
        view
    }

    fn bdi_web_refuses(args: &[&str]) -> Vec<String> {
        web::refusals(web_view(&bdi_web(args)))
    }

    /// The projects `bdi web` started in dunwich's checkout with `args` reads.
    fn bdi_web_reads(args: &[&str]) -> anyhow::Result<Vec<String>> {
        let cli = bdi_web(args);
        let cfg = config_for_this_run(
            TWO_PROJECTS,
            &two_repositories(),
            &Launch {
                reading: web::reading(web_view(&cli)),
                ..started_in("/srv/work/dunwich/src")
            },
            None,
        )?;
        Ok(read_by(&cfg).into_iter().map(str::to_string).collect())
    }

    /// A page has no directory it was started in, so `bdi web` reads every
    /// project unless its options name some, and then only those.
    #[test]
    fn bdi_web_reads_the_projects_its_options_name() {
        let read = |args: &[&str]| bdi_web_reads(args).expect("the config is ours to read");
        assert_eq!(read(&[]), ["dunwich", "ferry"]);
        assert_eq!(read(&["--all-projects"]), ["dunwich", "ferry"]);
        assert_eq!(read(&["--project", "ferry"]), ["ferry"]);
        assert_eq!(
            read(&["--project", "ferry", "--project", "dunwich"]),
            ["dunwich", "ferry"]
        );
    }

    /// Refused as the arguments are parsed, so before any config is read.
    #[test]
    fn bdi_web_refuses_an_address_with_no_port_and_shows_one_that_has_it() {
        for portless in [
            "127.0.0.1",
            "localhost",
            "localhost:",
            "8000",
            "::1",
            "[::1]",
            "[::1]:",
        ] {
            for after in [&[][..], &["8000"]] {
                let asked = [&["bdi", "web", "--listen", portless][..], after].concat();
                let refused = Cli::try_parse_from(&asked)
                    .err()
                    .unwrap_or_else(|| panic!("{asked:?} was taken"))
                    .to_string();
                assert!(
                    refused.contains(portless)
                        && refused.contains("the port is missing")
                        && refused.contains("127.0.0.1:8000"),
                    "{asked:?} said: {refused}"
                );
            }
        }
    }

    #[test]
    fn bdi_web_takes_an_address_or_a_host_name_with_a_port() {
        for address in [
            "127.0.0.1:8000",
            "127.0.0.1:0",
            "localhost:8000",
            "[::1]:8000",
        ] {
            match Cli::parse_from(["bdi", "web", "--listen", address]).passing {
                Some(Passing::Web { listen, .. }) => assert_eq!(listen.as_deref(), Some(address)),
                _ => panic!("bdi web parsed as something else"),
            }
        }
    }

    /// `bdi web` takes writes only where `--writes` turns them on.
    #[test]
    fn bdi_web_takes_writes_only_when_told_to() {
        let writes = |args: &[&str]| match bdi_web(args).passing {
            Some(Passing::Web { writes, .. }) => writes,
            _ => panic!("bdi web parsed as something else"),
        };
        assert!(!writes(&[]));
        assert!(writes(&["--writes"]));
    }

    #[test]
    fn bdi_web_refuses_a_project_the_config_does_not_hold_as_the_view_does() {
        let refused = bdi_web_reads(&["--project", "innsmouth"]).expect_err("no such project");
        let the_view = config_for_this_run(
            TWO_PROJECTS,
            &two_repositories(),
            &Launch {
                reading: Reading::Named(vec!["innsmouth".to_string()]),
                ..started_in("/srv/work/dunwich/src")
            },
            None,
        )
        .expect_err("no such project");
        assert_eq!(format!("{refused:#}"), format!("{the_view:#}"));
    }

    /// The view's options are parsed rather than unknown, each alone, so
    /// that bdi web can say why it will not take one.
    #[test]
    fn bdi_web_refuses_each_of_the_views_arguments_with_its_reason() {
        for (args, refusal) in REFUSED_BY_BDI_WEB {
            assert_eq!(bdi_web_refuses(args), [*refusal], "for {args:?}");
        }
    }

    #[test]
    fn bdi_web_names_every_refusal_at_once() {
        assert_eq!(
            bdi_web_refuses(&["--json", "--brief"]),
            [REFUSED_BY_BDI_WEB[0].1, REFUSED_BY_BDI_WEB[6].1]
        );
    }

    /// `--json` and `--beads` contradict the view's other options only in
    /// what they print, and bdi web prints nothing.
    #[test]
    fn bdi_web_refuses_the_printing_options_rather_than_their_conflicts() {
        assert_eq!(
            bdi_web_refuses(&["--beads", "--json", "--all", "--ready"]),
            [REFUSED_BY_BDI_WEB[0].1, REFUSED_BY_BDI_WEB[1].1]
        );
    }

    #[test]
    fn bdi_web_refuses_a_contradiction_as_the_view_does() {
        for pair in [
            &["--poll", "--no-poll"][..],
            &["--all-projects", "--project", "ferry"],
        ] {
            let asked = [&["bdi", "web", "--listen", "127.0.0.1:0"][..], pair].concat();
            assert!(Cli::try_parse_from(asked).is_err(), "{pair:?} was taken");
        }
    }

    #[test]
    fn bdi_web_refuses_nothing_it_honours() {
        for args in HONOURED_BY_BDI_WEB {
            assert!(bdi_web_refuses(args).is_empty(), "{args:?} was refused");
        }
    }

    /// `bdi web` asks no agent provider, so it draws every tree, which is
    /// what `--all` asks of the view.
    #[test]
    fn bdi_web_draws_the_trees_the_view_draws_under_all() {
        assert_eq!(
            web::EVERY_TREE,
            Cli::parse_from(["bdi", "--all"]).view.filter()
        );
    }

    #[test]
    fn bdi_web_help_lists_the_views_options() {
        let help = Cli::command()
            .find_subcommand_mut("web")
            .expect("bdi has a web subcommand")
            .render_long_help()
            .to_string();

        let refused = REFUSED_BY_BDI_WEB.iter().map(|(args, _)| *args);
        for args in refused.chain(HONOURED_BY_BDI_WEB.iter().copied()) {
            let named = if args[0].starts_with("--") {
                args[0]
            } else {
                "BEAD-ID"
            };
            assert!(help.contains(named), "bdi web --help leaves out {named}");
        }
    }

    fn the_view_polls(args: &[&str]) -> Polling {
        let cli = Cli::parse_from(["bdi"].iter().chain(args));
        Polling::asked_for(&cli.view.polling)
    }

    fn bdi_gates_polls(args: &[&str]) -> Polling {
        let cli = Cli::parse_from(["bdi", "gates"].iter().chain(args));
        let Some(Passing::Gates { polling, .. }) = &cli.passing else {
            panic!("bdi gates parsed as something else");
        };
        Polling::asked_for(polling)
    }

    /// How each project is kept current: what the run said, over what its
    /// config says.
    #[test]
    fn what_the_run_said_outranks_what_each_project_says() {
        for poll in [Poll::UntilCovered, Poll::Always, Poll::Never] {
            let project = a_project(poll);

            assert_eq!(Polling::AsConfigured.poll(&project), poll);
            assert_eq!(Polling::Everything.poll(&project), Poll::Always);
            assert_eq!(Polling::Nothing.poll(&project), Poll::Never);
        }
    }

    /// A config file is per user, so both `bdi`s in the case this exists for
    /// read the same one. The flag is what one of them differs by, and it has
    /// to win outright for that to be worth anything.
    #[test]
    fn the_socket_this_run_was_told_outranks_the_one_its_config_names() {
        let configured = a_config_watching(Some("/run/user/1000/first.sock"));

        assert_eq!(
            told_where_to_watch(
                &Cli::parse_from(["bdi", "--socket", "/run/user/1000/second.sock"]).view,
                &configured
            ),
            Some(PathBuf::from("/run/user/1000/second.sock"))
        );
    }

    /// A machine that needs the same path every run — one with no runtime
    /// directory to derive from — says so once in the file rather than in
    /// every invocation.
    #[test]
    fn a_run_that_says_nothing_watches_where_its_config_says() {
        let configured = a_config_watching(Some("/var/folders/T/bdi.sock"));

        assert_eq!(
            told_where_to_watch(&Cli::parse_from(["bdi"]).view, &configured),
            Some(PathBuf::from("/var/folders/T/bdi.sock"))
        );
    }

    /// Told by neither, nothing is told at all, and the path falls to
    /// `changes::where_writers_find_bdi` to derive as it always has.
    #[test]
    fn a_run_neither_told_nor_configured_is_told_nothing() {
        assert_eq!(
            told_where_to_watch(&Cli::parse_from(["bdi"]).view, &a_config_watching(None)),
            None
        );
    }

    fn a_config_watching(socket: Option<&str>) -> Config {
        let mut cfg = Config::naming(Vec::new());
        cfg.changes.socket = socket.map(PathBuf::from);
        cfg
    }

    fn a_project(poll: Poll) -> crate::config::Project {
        crate::config::Project {
            name: "dunwich".to_string(),
            path: PathBuf::from("/srv/work/dunwich"),
            database: None,
            user: None,
            server: None,
            on_dolt_server: false,
            address: None,
            environment_command: None,
            credential_command: None,
            prefix: None,
            poll,
            events_journal: false,
            serve: None,
            badges: Vec::new(),
            repo: None,
            worktrees: Vec::new(),
        }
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

    /// One bd row, with `parent` written beside its parent-child edge as bd
    /// writes it.
    fn row(id: &str, status: &str, deps: &[(&str, &str)]) -> serde_json::Value {
        let parent = deps
            .iter()
            .find(|(_, kind)| *kind == "parent-child")
            .map(|(on, _)| *on);
        serde_json::json!({
            "id": id, "title": format!("the work of {id}"), "status": status,
            "priority": 2, "issue_type": "task", "parent": parent,
            "description": format!("what {id} is for"),
            "dependencies": deps.iter().map(|(on, kind)| serde_json::json!({
                "issue_id": id, "depends_on_id": on, "type": kind,
            })).collect::<Vec<_>>(),
        })
    }

    /// A tracker that answers every command line a read spells from one
    /// whole set of rows, the way bd would, and remembers what it was asked.
    struct WholeTracker {
        rows: Vec<serde_json::Value>,
        wisps: Vec<serde_json::Value>,
        ready: Vec<&'static str>,
        asked: Mutex<Vec<String>>,
    }

    impl WholeTracker {
        fn answer(&self, rows: impl Iterator<Item = serde_json::Value>) -> String {
            serde_json::Value::Array(rows.collect()).to_string()
        }
    }

    /// A row as `bd list --brief` writes it, without its free text.
    fn briefly(mut row: serde_json::Value) -> serde_json::Value {
        row.as_object_mut().unwrap().remove("description");
        row
    }

    impl Runner for WholeTracker {
        fn run(
            &self,
            program: &str,
            args: &[&str],
            _cwd: Option<&Path>,
            _env: &Env,
        ) -> Result<String, RunFailure> {
            let unfinished = |row: &serde_json::Value| {
                !matches!(row["status"].as_str(), Some("closed" | "pinned"))
            };
            match (program, args) {
                ("herdr", ["session", "list", "--json"]) => {
                    Ok(r#"{"sessions":[{"default":true,"name":"default","running":true}]}"#.into())
                }
                ("herdr", _) => Ok(r#"{"result":{"agents":[]}}"#.into()),
                ("bd", ["-C", _, "--readonly", asked @ ..]) => {
                    self.asked.lock().unwrap().push(asked.join(" "));
                    Ok(match asked {
                        ["list", "--all", "--include-gates", "--limit", "0", "--json"] => {
                            self.answer(self.rows.iter().cloned())
                        }
                        ["list", "--include-gates", "--limit", "0", "--json"] => {
                            self.answer(self.rows.iter().filter(|r| unfinished(r)).cloned())
                        }
                        ["list", "--all", "--include-gates", "--brief", "--limit", "0", "--json"] => {
                            self.answer(self.rows.iter().cloned().map(briefly))
                        }
                        ["query", "ephemeral=true", ..] => self.answer(self.wisps.iter().cloned()),
                        ["ready", ..] => self.answer(
                            self.rows
                                .iter()
                                .chain(&self.wisps)
                                .filter(|r| self.ready.contains(&r["id"].as_str().unwrap()))
                                .cloned(),
                        ),
                        ["blocked", "--json"] => "[]".into(),
                        _ => panic!("no answer for bd {asked:?}"),
                    })
                }
                _ => Err(RunFailure::not_installed(program, "not on this machine")),
            }
        }
    }

    /// Every way a finished bead can place unfinished work in a tree, and
    /// finished work nothing unfinished reaches: kad-8 alone, kad-9 over its
    /// child, and kad-10 under a parent the tracker no longer holds. kad-11 is
    /// finished, but the config names it as a root. Every bead has a
    /// description.
    fn kadath() -> WholeTracker {
        WholeTracker {
            rows: vec![
                row("kad-1", "closed", &[]),
                row("kad-1.1", "open", &[("kad-1", "parent-child")]),
                row("kad-1.2", "closed", &[("kad-1", "parent-child")]),
                row("kad-1.2.1", "closed", &[("kad-1.2", "parent-child")]),
                row("kad-2", "open", &[("kad-3", "blocks")]),
                row("kad-3", "closed", &[]),
                row("kad-4", "closed", &[("kad-2", "blocks")]),
                row("kad-5", "open", &[("kad-6", "discovered-from")]),
                row("kad-6", "closed", &[]),
                row("kad-7", "closed", &[("kad-5", "related")]),
                row("kad-8", "closed", &[]),
                row("kad-9", "closed", &[]),
                row("kad-9.1", "closed", &[("kad-9", "parent-child")]),
                row("kad-10", "closed", &[("kad-99", "parent-child")]),
                row("kad-11", "closed", &[]),
                row("kad-12", "open", &[("kad-98", "blocks")]),
                row("kad-13", "pinned", &[]),
                row("kad-13.1", "open", &[("kad-13", "parent-child")]),
            ],
            wisps: vec![row("kad-wisp-1", "open", &[("kad-1", "parent-child")])],
            ready: vec!["kad-1.1", "kad-5", "kad-13.1", "kad-wisp-1"],
            asked: Mutex::default(),
        }
    }

    const KADATH: &str = r#"
[[projects]]
name = "kadath"
path = "/nowhere/kadath"

[roots.explicit]
kadath = ["kad-11"]
"#;

    fn noon() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-10-04T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    /// Every tree in `snapshot`, as JSON, with the free text of each finished
    /// bead taken out.
    fn trees_without_finished_text(snapshot: &Snapshot) -> serde_json::Value {
        let mut trees = serde_json::to_value(snapshot).unwrap()["trees"].take();
        for node in trees
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .flat_map(|tree| tree["nodes"].as_array_mut().unwrap())
        {
            if matches!(node["status"].as_str(), Some("closed" | "pinned")) {
                node.as_object_mut().unwrap().remove("description");
            }
        }
        trees
    }

    /// Asking the herdr app anything starts its core, so a run reads it only
    /// where the config has an `[hc]` table, and then with the label it names.
    #[test]
    fn the_herdr_app_is_read_beside_herdr_only_where_the_config_asks() {
        let runner = FakeRunner::default().with(
            "hc connect",
            include_str!("../tests/fixtures/hc_0.1.21_terminal_list.json"),
        );
        let without = Config::from_toml(KADATH).unwrap();
        let with = Config::from_toml(&format!(
            "{KADATH}\n[hc]\nsession_label = \"claude.session\"\n"
        ))
        .unwrap();

        assert_eq!(agents_for(&without, &runner).name(), "herdr");
        let both = agents_for(&with, &runner);
        assert_eq!(both.name(), "herdr and hc");
        let terminals = both.list(hc::SESSION).unwrap();
        assert_eq!(
            terminals[0].live_agent_session(),
            Some("4c1f0a2e-7d3b-4e8a-9f61-2b5c8d0e7a13")
        );
    }

    /// `--beads` reads every bead, but a finished one without its free text.
    /// What it lists is what a read of every whole row would list, and every
    /// tree is drawn the same but for the text of its finished beads. One
    /// project and two are both read this way.
    #[test]
    fn a_listing_read_without_finished_text_lists_what_a_whole_read_would() {
        let two =
            format!("{KADATH}\n[[projects]]\nname = \"ulthar\"\npath = \"/nowhere/ulthar\"\n");
        for config in [KADATH, two.as_str()] {
            let cfg = Config::from_toml(config).unwrap();
            let whole = kadath();
            let without_text = kadath();

            let everything = crate::app::run(
                &cfg,
                &herdr::Herdr::new(&whole),
                &bd::Cli::new(&whole),
                Filter::All,
                noon(),
            );
            let listed = read_for_each_bead(&cfg, None, &without_text, None, noon());

            assert_eq!(
                serde_json::to_value(Listing::of(&listed, &Only::default(), false)).unwrap(),
                serde_json::to_value(Listing::of(&everything, &Only::default(), false)).unwrap()
            );
            assert_eq!(
                trees_without_finished_text(&listed),
                trees_without_finished_text(&everything)
            );
            let asked = without_text.asked.lock().unwrap().clone();
            assert!(
                !asked.contains(&"list --all --include-gates --limit 0 --json".to_string()),
                "{asked:?}"
            );
        }
    }

    /// One bd row at a priority.
    fn row_at(priority: u8, id: &str, status: &str, deps: &[(&str, &str)]) -> serde_json::Value {
        let mut row = row(id, status, deps);
        row["priority"] = priority.into();
        row
    }

    /// `--beads --ready` lists what the ready list draws: the bead in
    /// progress, then the ready ones most urgent first. The epic bd answers
    /// ready is left out for its open children, as is the bead waiting on
    /// one of them and the closed one.
    #[test]
    fn the_beads_document_under_ready_lists_the_ready_list() {
        let cfg = Config::from_toml(
            "[[projects]]\nname = \"celephais\"\npath = \"/nowhere/celephais\"\n",
        )
        .unwrap();
        let tracker = WholeTracker {
            rows: vec![
                row_at(1, "cel-1", "open", &[]),
                row_at(3, "cel-1.1", "open", &[("cel-1", "parent-child")]),
                row_at(1, "cel-1.2", "open", &[("cel-1", "parent-child")]),
                row_at(2, "cel-1.3", "in_progress", &[("cel-1", "parent-child")]),
                row_at(
                    0,
                    "cel-1.4",
                    "open",
                    &[("cel-1", "parent-child"), ("cel-1.1", "blocks")],
                ),
                row_at(0, "cel-1.5", "closed", &[("cel-1", "parent-child")]),
            ],
            wisps: vec![],
            ready: vec!["cel-1", "cel-1.1", "cel-1.2"],
            asked: Mutex::default(),
        };

        let snapshot = read_for_each_bead(&cfg, None, &tracker, None, noon());
        let written: serde_json::Value = serde_json::from_str(
            &beads_document(&snapshot, true, &[], &Only::default(), false, &cfg.delivery).unwrap(),
        )
        .unwrap();

        let ids = |section: &str| -> Vec<&str> {
            written[section]
                .as_array()
                .unwrap()
                .iter()
                .map(|bead| bead["id"].as_str().unwrap())
                .collect()
        };
        assert_eq!(ids("in_progress"), ["cel-1.3"]);
        assert_eq!(ids("ready"), ["cel-1.2", "cel-1.1"]);
        assert_eq!(written["ready"][0]["description"], "what cel-1.2 is for");
        assert!(written.get("beads").is_none());
    }

    /// The trimming options are a way of narrowing `--beads`, and say nothing
    /// to the forest.
    #[test]
    fn the_trimming_options_are_taken_only_beside_beads() {
        for trim in [
            &["--label", "human"][..],
            &["--type", "bug"],
            &["--assignee", "ward"],
            &["--parent", "cel-1"],
        ] {
            assert!(Cli::try_parse_from([&["bdi", "--beads"][..], trim].concat()).is_ok());
            assert!(
                Cli::try_parse_from([&["bdi"][..], trim].concat()).is_err(),
                "{trim:?} was taken without --beads"
            );
        }
    }

    /// One bd row with its type, labels and assignee.
    fn row_as(
        id: &str,
        issue_type: &str,
        labels: &[&str],
        assignee: Option<&str>,
        deps: &[(&str, &str)],
    ) -> serde_json::Value {
        let mut row = row(id, "open", deps);
        row["issue_type"] = issue_type.into();
        row["labels"] = labels.into();
        row["assignee"] = assignee.into();
        row
    }

    /// A read told of no watcher makes no connection, though the config names
    /// a socket with one listening on it, as a `bdi watch` on a developer's
    /// machine is.
    #[test]
    fn a_listing_read_told_of_no_watcher_connects_to_none() {
        let dir = crate::collect::changes::testing::socket_temp_dir()
            .join(format!("bdi-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("watcher.sock");
        let _ = std::fs::remove_file(&socket);
        let watcher = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        watcher.set_nonblocking(true).unwrap();
        let cfg =
            Config::from_toml(&format!("{KADATH}\n[watcher]\nsocket = {socket:?}\n")).unwrap();

        read_for_each_bead(&cfg, None, &kadath(), None, noon());

        assert_eq!(watcher.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    }

    /// A listing shows no finished bead's free text, so it asks the watcher
    /// to leave it out, as it asks bd when it reads for itself.
    #[test]
    fn a_listing_read_through_a_watcher_asks_for_finished_beads_briefly() {
        let dir = crate::collect::changes::testing::socket_temp_dir()
            .join(format!("bdi-cli-brief-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("watcher.sock");
        let _ = std::fs::remove_file(&socket);
        let watcher = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let (asking, asked) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (connection, _) = watcher.accept().unwrap();
            let mut answering = connection.try_clone().unwrap();
            let mut line = String::new();
            std::io::BufRead::read_line(&mut std::io::BufReader::new(connection), &mut line)
                .unwrap();
            let line = line.trim_end().to_string();
            let refused = serde_json::json!({ "line": "refused", "asked": line, "reason": "unknown-project" });
            writeln!(answering, "{refused}").unwrap();
            let _ = asking.send(line);
        });
        let cfg = Config::from_toml(KADATH).unwrap();

        read_for_each_bead(&cfg, Some(&socket), &kadath(), None, noon());

        assert_eq!(
            asked.recv_timeout(std::time::Duration::from_secs(5)),
            Ok("watch-all kadath brief".to_string())
        );
    }

    /// What `bdi --beads` writes of celephais's beads with `asked` on its
    /// command line. The archive's two children and a grandchild hang under
    /// it, and the second child, a bug, waits on the bead outside it.
    fn celephais_trimmed_by(asked: &[&str]) -> anyhow::Result<serde_json::Value> {
        let cfg = Config::from_toml(
            "[[projects]]\nname = \"celephais\"\npath = \"/nowhere/celephais\"\n",
        )
        .unwrap();
        let tracker = WholeTracker {
            rows: vec![
                row_as("cel-1", "epic", &[], None, &[]),
                row_as(
                    "cel-1.1",
                    "task",
                    &["human", "urgent"],
                    Some("ward"),
                    &[("cel-1", "parent-child")],
                ),
                row_as(
                    "cel-1.1.1",
                    "task",
                    &["human"],
                    None,
                    &[("cel-1.1", "parent-child")],
                ),
                row_as(
                    "cel-1.2",
                    "bug",
                    &[],
                    Some("ward"),
                    &[("cel-1", "parent-child"), ("cel-2", "blocks")],
                ),
                row_as("cel-2", "task", &["urgent"], None, &[]),
            ],
            wisps: vec![],
            ready: vec!["cel-1", "cel-1.1", "cel-1.1.1", "cel-2"],
            asked: Mutex::default(),
        };
        let cli = Cli::try_parse_from([&["bdi", "--beads"][..], asked].concat())?;
        let only = only_asked_for(&cli.view, &cfg)?;

        let snapshot = read_for_each_bead(&cfg, None, &tracker, None, noon());
        Ok(serde_json::from_str(&beads_document(
            &snapshot,
            cli.view.ready,
            &[],
            &only,
            cli.view.brief,
            &cfg.delivery,
        )?)?)
    }

    fn ids_in<'a>(written: &'a serde_json::Value, section: &str) -> Vec<&'a str> {
        written[section]
            .as_array()
            .unwrap()
            .iter()
            .map(|bead| bead["id"].as_str().unwrap())
            .collect()
    }

    /// As `bd ready --label`: a bead is kept only where it carries every
    /// label named, whether they are named apart or between commas.
    #[test]
    fn label_keeps_the_beads_carrying_every_label_named() {
        let human = celephais_trimmed_by(&["--label", "human"]).unwrap();
        assert_eq!(ids_in(&human, "beads"), ["cel-1.1", "cel-1.1.1"]);

        for both in [
            &["--label", "human", "--label", "urgent"][..],
            &["--label", "human, urgent"],
        ] {
            let written = celephais_trimmed_by(both).unwrap();
            assert_eq!(ids_in(&written, "beads"), ["cel-1.1"], "{both:?}");
        }
    }

    /// A parent in a project the run does not read has nothing beneath it
    /// that the run could list, so it is refused rather than answered empty.
    #[test]
    fn a_parent_in_a_project_not_read_is_refused() {
        let err = celephais_trimmed_by(&["--parent", "kadath:kad-1"]).unwrap_err();

        assert!(err.to_string().contains("kadath"), "{err}");
    }

    /// Each trimming option and `--brief` reach both listings, and a parent
    /// is named bare or by its project as a root is.
    #[test]
    fn the_beads_options_reach_the_listing_they_narrow() {
        let listed = celephais_trimmed_by(&[
            "--type",
            "task",
            "--assignee",
            "ward",
            "--parent",
            "celephais:cel-1",
            "--brief",
        ])
        .unwrap();
        assert_eq!(ids_in(&listed, "beads"), ["cel-1.1"]);
        assert!(listed["beads"][0].get("description").is_none());

        let ready = celephais_trimmed_by(&[
            "--ready", "--label", "human", "--parent", "cel-1.1", "--brief",
        ])
        .unwrap();
        assert_eq!(ids_in(&ready, "ready"), ["cel-1.1.1"]);
        assert!(ready["ready"][0].get("description").is_none());
    }

    #[test]
    fn brief_is_taken_only_beside_beads() {
        assert!(Cli::try_parse_from(["bdi", "--beads", "--brief"]).is_ok());
        assert!(Cli::try_parse_from(["bdi", "--brief"]).is_err());
    }
}
