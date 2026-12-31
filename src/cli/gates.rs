//! `bdi gates`: every configured project's gh:pr, gh:issue, gh:release and
//! gh:run gates, settled on a poll and, where it listens, a pull request's gates on
//! each of GitHub's deliveries, and its timer gates at their deadlines, with
//! what each settling found said on stdout. It reads the gates of each project
//! a running `bdi watch` answers for from what the watcher holds, and hears
//! the watcher as it hears a producer on the socket it is given, so it reads
//! a tracker the clock does not read only once either says it changed, and
//! closes a bead gate as soon as either says the tracker holding its bead
//! changed.

use std::collections::{BTreeSet, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::Context;
use chrono::{DateTime, Utc};

use crate::app::gates::{Found, Kept, Read};
use crate::clock;
use crate::collect::bd;
use crate::collect::changes;
use crate::collect::environment::EnvironmentCache;
use crate::collect::gates::{Done, Told};
use crate::collect::run::RealRunner;
use crate::collect::watched::AsAProducer;
use crate::collect::webhook::{self, Delivery, Heard, Named, Secret};
use crate::config::{Gates, Project};
use crate::model::gate::Fault;
use crate::view::phrase::{self, spelled_out};

use super::{
    not_taking_connections, read_config, socket_refused, where_this_machine_watches, Launch,
    Polling, Reading,
};

/// Where the secret GitHub signs deliveries with is read from, where no file
/// is named for it.
const SECRET_VARIABLE: &str = "BDI_GATES_WEBHOOK_SECRET";

/// How long GitHub is left alone after a rate limit it does not say the end
/// of, which is the least GitHub asks of a client refused for a secondary
/// limit.
const UNSAID_WAIT: Duration = Duration::from_secs(60);

/// Look at the gates, report, and look again `[gates] poll_seconds` later,
/// until a signal ends the process. Listening on `listen`, settle the pull
/// request each delivery names in between. Close a timer gate the last look
/// found at its deadline, in between as well. Given a `socket`, take
/// producers' reports on it. Hear the watcher this machine runs as a producer
/// too, read each project it answers for from what it holds, and read a
/// tracker the clock does not read only once a producer or the watcher says
/// it changed. `polling` says which trackers the clock
/// reads, over what each project's `poll` says. Nothing a settling finds
/// stops the
/// next one, though a rate limit puts it off: GitHub is asked nothing until
/// the limit resets, and a delivery in the meantime is left to the look after.
///
/// Every settling runs on this one thread, one after another, which is what
/// keeps a delivery and a look arriving together from closing a gate twice
/// or telling a bead twice.
///
/// The config is read once. Replacing what it settles is a restart.
pub(super) fn settle(
    config: &Path,
    listen: Option<&str>,
    secret_file: Option<&Path>,
    socket: Option<PathBuf>,
    polling: Polling,
) -> anyhow::Result<ExitCode> {
    let from_environment = std::env::var(SECRET_VARIABLE).ok();
    std::env::remove_var(SECRET_VARIABLE);
    let secret = listen
        .map(|_| secret(secret_file, from_environment))
        .transpose()?;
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
    let projects: Vec<Project> = cfg
        .read()
        .map(|project| Project {
            poll: polling.poll(project),
            ..project.clone()
        })
        .collect();
    let (to_settle, woken) = mpsc::sync_channel(webhook::MOST_WAITING);
    let (heard_by, heard, change_waiting) = passing_on(to_settle.clone());
    let covering = changes::Reported::watching(projects.iter().map(|each| each.name.clone()));
    let watcher_at = where_this_machine_watches(&cfg);
    let watcher = AsAProducer::heard_from(
        watcher_at.as_deref(),
        &projects,
        heard_by.clone(),
        cfg.gates.poll(),
    );
    // Held, not discarded: the socket comes off the filesystem when this
    // returns.
    let _socket = match socket.as_ref() {
        Some(at) => Some(
            changes::watch(
                Some(at.clone()),
                &covering,
                heard_by.told_here(),
                not_taking_connections("bdi gates", at.clone()),
            )
            .map_err(|refused| {
                anyhow::anyhow!(
                    "bdi gates cannot take reports: {}",
                    socket_refused(&refused, "bdi gates", "with --socket")
                )
            })?,
        ),
        None => None,
    };
    let trackers = bd::Cli::new(&RealRunner)
        .waiting_at_most(cfg.bd.deadline())
        .caching_environments(EnvironmentCache::here())
        .reading_gates_through(&watcher);
    let reading_github = Arc::new(AtomicBool::new(true));
    let listening = match (listen, secret) {
        (Some(address), Some(secret)) => Some(webhook::listen(
            address,
            secret,
            to_settle.clone(),
            Arc::clone(&reading_github),
            |heard| {
                if let Some(said) = refused(heard) {
                    println!("{said}");
                }
            },
        )?),
        _ => None,
    };
    println!(
        "{}",
        started(
            &cfg.gates,
            projects.len(),
            listening,
            socket.as_deref(),
            watcher_at.as_deref()
        )
    );
    let mut kept = Kept::new(projects);
    let mut next_look = Instant::now();
    // ponytail: one wait for every host. Wait per host if one `bdi gates`
    // ever settles for logins on two hosts at once.
    let mut rate_limited_until = Instant::now();
    let told = Told::default();
    let mut unseen = SaidUnseen::default();
    let mut a_change_is_owed_a_turn = false;
    loop {
        let now = Instant::now();
        // ponytail: a report is timed when the loop next wakes, so a lapse is
        // said up to one look late. Time each report as it arrives if that
        // ever matters.
        hear(&mut kept, &heard, now);
        let deadline = kept.next_deadline();
        let settling = if now >= next_look {
            let settling = kept.look(
                &trackers,
                &RealRunner,
                &cfg.gates,
                &told,
                now,
                clock::now(),
                cfg.changes.covered_for(),
            );
            next_look = Instant::now() + cfg.gates.poll();
            settling
        } else if deadline.is_some_and(|deadline| deadline <= clock::now()) {
            kept.timers_run_out(&trackers, &cfg.gates, clock::now())
        } else if std::mem::take(&mut a_change_is_owed_a_turn) && change_waiting.taken() {
            hear(&mut kept, &heard, Instant::now());
            kept.changed(&trackers, &cfg.gates)
        } else {
            let wake = deadline
                .and_then(instant_of)
                .map_or(next_look, |deadline| deadline.min(next_look));
            let waiting = if change_waiting.waiting() {
                Duration::ZERO
            } else {
                wake - now
            };
            let received = woken.recv_timeout(waiting);
            a_change_is_owed_a_turn = matches!(received, Ok(Woken::Delivered(_)));
            match received {
                Ok(Woken::Changed) => continue,
                Ok(Woken::Delivered(Delivery { named, .. }))
                    if Instant::now() < rate_limited_until =>
                {
                    println!(
                        "{}",
                        spelled_out(&format!(
                            "{named}: a delivery came while GitHub's rate limit is waited \
                             out, so the next look settles it"
                        ))
                    );
                    continue;
                }
                Ok(Woken::Delivered(Delivery { named, said })) => {
                    hear(&mut kept, &heard, Instant::now());
                    let said = said.as_ref();
                    match named {
                        Named::PullRequest(pull_request) => kept.delivered(
                            &trackers,
                            &RealRunner,
                            &cfg.gates,
                            pull_request,
                            said,
                            &told,
                        ),
                        Named::Commit(commit) => kept.delivered_commit(
                            &trackers,
                            &RealRunner,
                            &cfg.gates,
                            commit,
                            said,
                            &told,
                        ),
                    }
                }
                Err(_) if change_waiting.taken() => {
                    hear(&mut kept, &heard, Instant::now());
                    kept.changed(&trackers, &cfg.gates)
                }
                Err(_) => continue,
            }
        };
        if kept.settled(&settling) {
            change_waiting.raise();
        }
        match settling.github {
            Read::Answered => reading_github.store(true, Ordering::SeqCst),
            Read::Refused => reading_github.store(false, Ordering::SeqCst),
            Read::Unasked => {}
        }
        for found in settling.found {
            if let Found::RateLimited { resets, .. } = found {
                rate_limited_until = waited_out(resets);
                next_look = next_look.max(rate_limited_until);
            }
            if !unseen.is_news(&found) {
                continue;
            }
            if let Some(said) = reported(&found) {
                println!("{said}");
            }
        }
    }
}

/// What wakes the loop between looks.
enum Woken {
    /// A delivery from GitHub named something to settle.
    Delivered(Delivery),
    /// A producer said a tracker changed.
    Changed,
}

impl From<Delivery> for Woken {
    fn from(delivery: Delivery) -> Self {
        Woken::Delivered(delivery)
    }
}

/// What producers report, kept for the loop as it was, with a change kept
/// waiting for the loop and the loop woken for it. A producer is never held
/// up by a full queue of wakes, because the loop may be waiting on the
/// watcher whose thread is reporting. The loop takes a waiting change at
/// its next wake of any kind. A report the loop has yet to take is not
/// passed on again, since hearing it twice changes nothing.
#[derive(Clone)]
struct Passing {
    heard: mpsc::Sender<Report>,
    unheard: Unheard,
    teller: Teller,
    wake: mpsc::SyncSender<Woken>,
    waiting: ChangeWaiting,
}

/// A producer's report, and who told it.
type Report = (Teller, changes::Heard);

/// The reports passed on to the loop that it has yet to take.
#[derive(Clone, Default)]
struct Unheard(Arc<Mutex<HashSet<Report>>>);

impl Unheard {
    fn reports(&self) -> std::sync::MutexGuard<'_, HashSet<Report>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The reports passed on to the loop, for it to take.
struct Reports {
    heard: mpsc::Receiver<Report>,
    unheard: Unheard,
}

impl Reports {
    /// The next report passed on, if one is waiting.
    fn try_recv(&self) -> Result<Report, mpsc::TryRecvError> {
        let report = self.heard.try_recv()?;
        self.unheard.reports().remove(&report);
        Ok(report)
    }

    /// Each report waiting as this is asked, and none passed on after.
    fn waiting(&self) -> impl Iterator<Item = Report> + '_ {
        let waiting = self.unheard.reports().len();
        (0..waiting).map_while(|_| self.try_recv().ok())
    }
}

impl Drop for Reports {
    /// Pass on every report from now, so the reporter learns the loop has
    /// gone.
    fn drop(&mut self) {
        self.unheard.reports().clear();
    }
}

/// Who told this run of a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Teller {
    /// The watcher, as a producer heard through it.
    TheWatcher,
    /// A producer on this run's own socket, which the watcher may not have
    /// heard.
    AProducerHere,
    /// The watcher, no longer answering for a project, which says nothing
    /// of whether a producer covers it.
    TheWatcherLettingGo,
}

impl Passing {
    /// This, for the reports a producer makes on this run's own socket.
    fn told_here(&self) -> Self {
        Self {
            teller: Teller::AProducerHere,
            ..self.clone()
        }
    }
}

impl changes::Report for Passing {
    fn report(&self, heard: changes::Heard) -> bool {
        let changed = matches!(
            heard,
            changes::Heard::Changed(_) | changes::Heard::Written(_)
        );
        let report = (self.teller, heard);
        if !self.unheard.reports().insert(report.clone()) {
            return true;
        }
        if self.heard.send(report).is_err() {
            return false;
        }
        if !changed || self.waiting.0.swap(true, Ordering::SeqCst) {
            return true;
        }
        !matches!(
            self.wake.try_send(Woken::Changed),
            Err(mpsc::TrySendError::Disconnected(_))
        )
    }

    fn unanswered(&self, project: String) -> bool {
        Self {
            teller: Teller::TheWatcherLettingGo,
            ..self.clone()
        }
        .report(changes::Heard::Changed(project))
    }
}

/// Whether a producer has reported a change the loop has not yet taken.
#[derive(Clone, Default)]
struct ChangeWaiting(Arc<AtomicBool>);

impl ChangeWaiting {
    /// Whether a change is waiting, left for the loop to take once nothing
    /// else queued for it is.
    fn waiting(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// Have the loop read again what settling found bd holds otherwise.
    fn raise(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// Whether a change was waiting, which the loop now takes.
    fn taken(&self) -> bool {
        self.0.swap(false, Ordering::SeqCst)
    }
}

fn passing_on(wake: mpsc::SyncSender<Woken>) -> (Passing, Reports, ChangeWaiting) {
    let (passed_on, heard) = mpsc::channel();
    let unheard = Unheard::default();
    let waiting = ChangeWaiting::default();
    (
        Passing {
            heard: passed_on,
            unheard: unheard.clone(),
            teller: Teller::TheWatcher,
            wake,
            waiting: waiting.clone(),
        },
        Reports { heard, unheard },
        waiting,
    )
}

/// Take every report a producer made before this turn, `now`, so a
/// delivery settles against what they said. A report made meanwhile waits
/// for the next turn, so producers cannot keep the loop here.
fn hear(kept: &mut Kept, reports: &Reports, now: Instant) {
    for (teller, heard) in reports.waiting() {
        match teller {
            Teller::TheWatcher => kept.heard(&heard, now),
            Teller::AProducerHere => kept.heard_here(&heard, now),
            Teller::TheWatcherLettingGo => kept.unanswered(heard.project()),
        }
    }
}

/// The events already said to be unseen, by repository. A token GitHub
/// refuses a field is refused it for every pull request in the repository on
/// every look, so each is said once.
#[derive(Default)]
struct SaidUnseen(BTreeSet<(String, &'static str)>);

impl SaidUnseen {
    /// Whether `found` is worth saying: anything but an event already said
    /// to be unseen in its repository. GitHub reads a repository's name in
    /// any case, so this does not heed it.
    fn is_news(&mut self, found: &Found) -> bool {
        match found {
            Found::Unseen {
                pull_request,
                happening,
                ..
            } => self
                .0
                .insert((pull_request.repo.to_ascii_lowercase(), happening)),
            _ => true,
        }
    }
}

/// When GitHub may be asked again after a rate limit that `resets` then, or
/// that GitHub did not say the end of. GitHub's reset is by its own clock, so
/// it is measured from the machine's and never from one held still.
fn waited_out(resets: Option<DateTime<Utc>>) -> Instant {
    resets.map_or(Instant::now() + UNSAID_WAIT, |at| {
        Instant::now() + until(at, Utc::now())
    })
}

/// The instant the clock reads `at`, or now where that has passed, and
/// nothing by a clock that stands still, which never comes to read it.
fn instant_of(at: DateTime<Utc>) -> Option<Instant> {
    (!clock::stands_still()).then(|| Instant::now() + until(at, clock::now()))
}

fn until(at: DateTime<Utc>, now: DateTime<Utc>) -> Duration {
    (at - now).to_std().unwrap_or(Duration::ZERO)
}

/// The secret, from `file` where one is named and from what
/// [`SECRET_VARIABLE`] held otherwise.
///
/// The caller takes the variable out of the environment before any thread
/// starts, which is when changing the environment is sound, and whether or
/// not it is used, so no `bd` or `gh` this run starts is handed it.
fn secret(file: Option<&Path>, from_environment: Option<String>) -> anyhow::Result<Secret> {
    let text = match (file, from_environment) {
        (Some(file), _) => std::fs::read_to_string(file)
            .with_context(|| format!("reading the webhook secret from {}", file.display()))?,
        (None, Some(text)) => text,
        (None, None) => anyhow::bail!(
            "--listen needs the secret GitHub signs deliveries with, from \
             --webhook-secret-file or {SECRET_VARIABLE}"
        ),
    };
    Secret::new(&text).context("the webhook secret is empty")
}

fn started(
    gates: &Gates,
    projects: usize,
    listening: Option<SocketAddr>,
    socket: Option<&Path>,
    watcher: Option<&Path>,
) -> String {
    let mut owners = if gates.owners.is_empty() {
        "every owner's repositories".to_string()
    } else {
        format!("repositories owned by {}", gates.owners.join(", "))
    };
    if !gates.excluded_owners.is_empty() {
        owners += &format!(
            " except those owned by {}",
            gates.excluded_owners.join(", ")
        );
    }
    let plural = if projects == 1 { "" } else { "s" };
    let deliveries = match listening {
        Some(address) => format!(", and on GitHub's deliveries to {address}"),
        None => String::new(),
    };
    let reports = match socket {
        Some(at) => format!(
            ", reading a tracker a producer covers once it reports a change to {}",
            at.display()
        ),
        None => String::new(),
    };
    let watched = match watcher {
        Some(at) => format!(
            ", hearing which trackers changed from a bdi watch at {} whenever one runs there",
            at.display()
        ),
        None => String::new(),
    };
    // A timer gate and a bead gate name no repository.
    let kinds = if gates.settles(None) {
        "gh:pr, gh:issue, gh:release, gh:run, timer and bead"
    } else {
        "gh:pr, gh:issue, gh:release and gh:run"
    };
    format!(
        "bdi gates: settling the {kinds} gates of {projects} project{plural}, for {owners}, every \
         {}s{deliveries}{reports}{watched}",
        gates.poll_seconds
    )
}

/// A delivery refused or passed over, as one line, or nothing for one there
/// is nothing to say about.
fn refused(heard: &Heard) -> Option<&'static str> {
    match heard {
        Heard::Unsigned => Some("a delivery was refused: it carries no X-Hub-Signature-256"),
        Heard::Forged => {
            Some("a delivery was refused: its X-Hub-Signature-256 is not the secret's")
        }
        Heard::NamesNoPullRequest => {
            Some("a signed pull_request delivery was passed over: it names no pull request")
        }
        Heard::TooLarge => {
            Some("a delivery was refused: it is larger than any pull_request delivery")
        }
        Heard::Unmeasured => {
            Some("a delivery was refused: it does not give its Content-Length up front")
        }
        Heard::Healthy | Heard::Settle(_) | Heard::Ignored | Heard::Unknown => None,
    }
}

/// What a look found, as one line, or nothing for a bead told on an earlier
/// look. A pull request closed unmerged leaves its gate open, so it is
/// settled again on every look and would otherwise say so every time.
fn reported(found: &Found) -> Option<String> {
    let line = match found {
        Found::TrackerUnread { project, failure } => format!(
            "{project}: its gates could not be read: {}",
            phrase::tracker_failure(failure)
        ),
        Found::Unsettleable {
            project,
            gate,
            faults,
        } => format!(
            "{project}: gate {gate} cannot be settled: {}",
            faults.iter().map(fault).collect::<Vec<_>>().join(", and ")
        ),
        Found::GitHubUnread {
            pull_request,
            failure,
        } => format!(
            "{pull_request}: GitHub did not say where it stands, so no gate waiting on it was \
             touched: {failure}"
        ),
        Found::Unseen {
            pull_request,
            happening,
            why,
        } => format!(
            "{pull_request}: bdi gates cannot see whether it {happening}, so it acts on \
             everything else and says this once for {}: {why}",
            pull_request.repo
        ),
        Found::CommitUnread { commit, failure } => format!(
            "{commit}: GitHub did not say which pull requests it heads, so none was settled: \
             {failure}"
        ),
        Found::RateLimited {
            pull_request,
            resets: Some(resets),
        } => format!(
            "{pull_request}: GitHub refused it for the rate limit of the login gh runs as, so \
             GitHub is asked nothing more until the limit resets at {}",
            resets.format("%Y-%m-%d %H:%M:%S UTC")
        ),
        Found::RateLimited {
            pull_request,
            resets: None,
        } => format!(
            "{pull_request}: GitHub refused it for a rate limit without saying when it resets, \
             so GitHub is asked nothing more for at least {}s",
            UNSAID_WAIT.as_secs()
        ),
        Found::UpstreamUnread {
            project,
            gate,
            upstream,
            failure,
        } => format!(
            "{upstream}: GitHub did not answer for it, so {project} left gate {gate} open: \
             {failure}"
        ),
        Found::AwaitedUnread {
            project,
            gate,
            holder,
            bead,
            failure,
        } => format!(
            "{holder}: {bead} could not be read, so {project} left gate {gate} open: {}",
            phrase::tracker_failure(failure)
        ),
        Found::Ended {
            project,
            gate,
            happened,
            done,
        } => match done {
            Ok(()) => format!("{happened}: {project} closed gate {gate}"),
            Err(failure) => format!(
                "{happened}: {project} could not close gate {gate}: {}",
                phrase::tracker_failure(failure)
            ),
        },
        Found::Failed {
            project,
            gate,
            happened,
        } => format!("{happened}: {project} left gate {gate} open"),
        Found::Lapsed {
            project,
            silent_for,
        } => format!(
            "{project}: no producer has said anything of it for {}s, so its gates are settled \
             as last read until one does",
            silent_for.as_secs()
        ),
        Found::Vouched { project } => format!("{project}: a producer is covering it again"),
        Found::Moved { .. } => return None,
        Found::Settling {
            pull_request,
            happening,
            project,
            bead,
            done,
        } => match done {
            Ok(Done::Resolved) => {
                format!("{pull_request} {happening}: {project} closed gate {bead}")
            }
            Ok(Done::Commented) => format!("{pull_request} {happening}: {project} told {bead}"),
            Ok(Done::AlreadyCommented) => return None,
            Err(failure) => format!(
                "{pull_request}: {project} could not settle {bead}: {}",
                phrase::tracker_failure(failure)
            ),
        },
    };
    Some(spelled_out(&line))
}

fn fault(fault: &Fault) -> String {
    match fault {
        Fault::NoRepo => "it names no repo".to_string(),
        Fault::NoAwaitId => "it has no await id".to_string(),
        Fault::AwaitIdNotANumber(id) => format!("its await id “{id}” is not a number"),
        Fault::WorkflowName(workflow) => format!(
            "its await id “{workflow}” names a workflow rather than one of its runs, and bdi \
             gates waits only on a run's id"
        ),
        Fault::UnknownAwaits(awaits) => {
            format!("it awaits “{awaits}”, which is neither ready_for_review nor approved")
        }
        Fault::Undated => "it does not say when it was made".to_string(),
        Fault::NoTimeout => "it has no timeout".to_string(),
        Fault::NoProjectHolds(bead) => format!(
            "it awaits {bead}, whose prefix is not its own and is stated by no one project \
             this config names"
        ),
        Fault::NoSuchBead { project, bead } => {
            format!("it awaits {bead}, which {project} does not hold")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::changes::Report;
    use crate::collect::gates::PullRequest;
    use crate::collect::run::{FailureKind, RunFailure};
    use crate::collect::webhook::Commit;
    use crate::model::snapshot::TrackerFailure;

    fn told(happening: &'static str, done: Result<Done, TrackerFailure>) -> Option<String> {
        reported(&Found::Settling {
            pull_request: PullRequest {
                repo: "example/ark".to_string(),
                number: 7,
            },
            happening,
            project: "arkham".to_string(),
            bead: "ark-2ud".to_string(),
            done,
        })
    }

    fn unseen(repo: &str, number: u64, happening: &'static str) -> Found {
        Found::Unseen {
            pull_request: PullRequest {
                repo: repo.to_string(),
                number,
            },
            happening,
            why: "GitHub would not let gh read the checks on its head commit: Resource not accessible by personal \
                  access token"
                .to_string(),
        }
    }

    #[test]
    fn an_event_github_hid_is_reported_with_why() {
        assert_eq!(
            reported(&unseen("example/ark", 7, "has failing checks")).as_deref(),
            Some(
                "example/ark#7: bdi gates cannot see whether it has failing checks, so it acts \
                 on everything else and says this once for example/ark: GitHub would not let gh \
                 read the checks on its head commit: Resource not accessible by personal access token"
            )
        );
    }

    /// A token GitHub refuses a field is refused it on every look.
    #[test]
    fn an_event_github_hid_is_said_once_for_each_repository() {
        let mut said = SaidUnseen::default();

        let news: Vec<bool> = [
            unseen("example/ark", 7, "has failing checks"),
            unseen("example/ark", 42, "has failing checks"),
            unseen("Example/Ark", 7, "has failing checks"),
            unseen("example/ark", 7, "was reviewed"),
            unseen("example/arc", 7, "has failing checks"),
            unseen("example/ark", 7, "has failing checks"),
        ]
        .iter()
        .map(|found| said.is_news(found))
        .collect();

        assert_eq!(news, [true, false, false, true, true, false]);
    }

    #[test]
    fn everything_but_an_event_github_hid_is_always_news() {
        let mut said = SaidUnseen::default();
        let merged = Found::Settling {
            pull_request: PullRequest {
                repo: "example/ark".to_string(),
                number: 7,
            },
            happening: "merged",
            project: "arkham".to_string(),
            bead: "ark-2ud".to_string(),
            done: Ok(Done::Resolved),
        };

        assert!(said.is_news(&merged));
        assert!(said.is_news(&merged));
    }

    #[test]
    fn a_bead_told_its_pull_request_closed_unmerged_is_reported_once() {
        assert_eq!(
            told("closed unmerged", Ok(Done::Commented)).as_deref(),
            Some("example/ark#7 closed unmerged: arkham told ark-2ud")
        );
        assert_eq!(told("closed unmerged", Ok(Done::AlreadyCommented)), None);
    }

    #[test]
    fn a_gate_closed_on_a_merge_is_reported_as_merged() {
        assert_eq!(
            told("merged", Ok(Done::Resolved)).as_deref(),
            Some("example/ark#7 merged: arkham closed gate ark-2ud")
        );
    }

    #[test]
    fn a_write_that_failed_is_reported_against_its_bead() {
        assert_eq!(
            told(
                "closed unmerged",
                Err(TrackerFailure::Unavailable {
                    command: None,
                    said: None,
                    unanswered: false,
                })
            )
            .as_deref(),
            Some("example/ark#7: arkham could not settle ark-2ud: the tracker did not answer")
        );
    }

    #[test]
    fn a_commit_whose_pull_requests_github_did_not_list_is_reported_by_its_name() {
        assert_eq!(
            reported(&Found::CommitUnread {
                commit: Commit {
                    repo: "example/ark".to_string(),
                    sha: "5eaf00d".to_string(),
                },
                failure: RunFailure {
                    kind: FailureKind::Unavailable,
                    program: "gh".to_string(),
                    detail: "gh did not answer".to_string(),
                    unreadable: None,
                    ran: None,
                },
            })
            .as_deref(),
            Some(
                "example/ark@5eaf00d: GitHub did not say which pull requests it heads, so none \
                 was settled: gh did not answer"
            )
        );
    }

    #[test]
    fn a_rate_limit_github_does_not_say_the_end_of_is_reported_with_the_least_wait() {
        assert_eq!(
            reported(&Found::RateLimited {
                pull_request: PullRequest {
                    repo: "example/ark".to_string(),
                    number: 7,
                },
                resets: None,
            })
            .as_deref(),
            Some(
                "example/ark#7: GitHub refused it for a rate limit without saying when it \
                 resets, so GitHub is asked nothing more for at least 60s"
            )
        );
    }

    #[test]
    fn a_rate_limit_github_says_no_reset_for_is_waited_out_for_the_least_wait() {
        let before = Instant::now();

        let until = waited_out(None);

        assert!(until >= before + UNSAID_WAIT);
        assert!(until <= Instant::now() + UNSAID_WAIT);
    }

    #[test]
    fn a_tracker_that_did_not_answer_is_reported_by_name() {
        assert_eq!(
            reported(&Found::TrackerUnread {
                project: "dunwich".to_string(),
                failure: TrackerFailure::Unavailable {
                    command: None,
                    said: None,
                    unanswered: false,
                },
            })
            .as_deref(),
            Some("dunwich: its gates could not be read: the tracker did not answer")
        );
    }

    #[test]
    fn a_gate_that_cannot_be_settled_is_reported_with_every_reason() {
        assert_eq!(
            reported(&Found::Unsettleable {
                project: "arkham".to_string(),
                gate: "ark-tg0".to_string(),
                faults: vec![
                    Fault::NoRepo,
                    Fault::AwaitIdNotANumber("the-ninth".to_string())
                ],
            })
            .as_deref(),
            Some(
                "arkham: gate ark-tg0 cannot be settled: it names no repo, and its \
                 await id “the-ninth” is not a number"
            )
        );
        assert_eq!(
            reported(&Found::Unsettleable {
                project: "arkham".to_string(),
                gate: "ark-g1".to_string(),
                faults: vec![Fault::NoAwaitId],
            })
            .as_deref(),
            Some("arkham: gate ark-g1 cannot be settled: it has no await id")
        );
        assert_eq!(
            reported(&Found::Unsettleable {
                project: "arkham".to_string(),
                gate: "ark-g1".to_string(),
                faults: vec![Fault::UnknownAwaits("merged".to_string())],
            })
            .as_deref(),
            Some(
                "arkham: gate ark-g1 cannot be settled: it awaits “merged”, which is neither \
                 ready_for_review nor approved"
            )
        );
        assert_eq!(
            reported(&Found::Unsettleable {
                project: "arkham".to_string(),
                gate: "ark-68j".to_string(),
                faults: vec![Fault::WorkflowName("release.yml".to_string())],
            })
            .as_deref(),
            Some(
                "arkham: gate ark-68j cannot be settled: its await id “release.yml” names a \
                 workflow rather than one of its runs, and bdi gates waits only on a run's id"
            )
        );
    }

    #[test]
    fn a_gate_whose_run_failed_is_reported_as_left_open() {
        assert_eq!(
            reported(&Found::Failed {
                project: "arkham".to_string(),
                gate: "ark-tft".to_string(),
                happened: "example/ark's run 4242 of CI failed".to_string(),
            })
            .as_deref(),
            Some("example/ark's run 4242 of CI failed: arkham left gate ark-tft open")
        );
    }

    #[test]
    fn a_gate_closed_because_its_pull_request_left_draft_is_reported_as_ready_for_review() {
        assert_eq!(
            told("is ready for review", Ok(Done::Resolved)).as_deref(),
            Some("example/ark#7 is ready for review: arkham closed gate ark-2ud")
        );
    }

    #[test]
    fn a_control_character_the_tracker_wrote_is_spelled_out_on_the_line() {
        assert_eq!(
            reported(&Found::Unsettleable {
                project: "arkham".to_string(),
                gate: "ark-tg0".to_string(),
                faults: vec![Fault::AwaitIdNotANumber("\u{1b}[2J\nforged".to_string())],
            })
            .as_deref(),
            Some(
                "arkham: gate ark-tg0 cannot be settled: its await id \
                 “\\u{1b}[2J\\nforged” is not a number"
            )
        );
    }

    #[test]
    fn a_delivery_passed_over_or_refused_says_why_and_one_taken_says_nothing() {
        assert_eq!(
            refused(&Heard::NamesNoPullRequest),
            Some("a signed pull_request delivery was passed over: it names no pull request")
        );
        assert_eq!(
            refused(&Heard::Unmeasured),
            Some("a delivery was refused: it does not give its Content-Length up front")
        );
        assert_eq!(
            refused(&Heard::TooLarge),
            Some("a delivery was refused: it is larger than any pull_request delivery")
        );
        assert_eq!(
            refused(&Heard::Settle(Delivery {
                named: Named::PullRequest(PullRequest {
                    repo: "example/ark".to_string(),
                    number: 7,
                }),
                said: None,
            })),
            None
        );
        assert_eq!(refused(&Heard::Ignored), None);
    }

    /// Such as when GitHub's deliveries fill the queue, or the loop is
    /// waiting on the watcher whose thread is reporting: the producer is
    /// not held up, and the loop takes the change at its next wake.
    #[test]
    fn a_change_reported_while_the_loop_has_wakes_waiting_is_answered_and_kept_for_it() {
        let (wake, woken) = mpsc::sync_channel(1);
        wake.try_send(Woken::Changed).expect("room for one");
        let (passing, heard, waiting) = passing_on(wake);

        let (answered, answer) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = answered.send(passing.report(changes::Heard::Changed("arkham".to_string())));
        });

        assert_eq!(answer.recv_timeout(Duration::from_secs(5)), Ok(true));
        assert_eq!(
            heard.try_recv(),
            Ok((
                Teller::TheWatcher,
                changes::Heard::Changed("arkham".to_string())
            ))
        );
        assert!(matches!(woken.try_recv(), Ok(Woken::Changed)));
        assert!(waiting.taken());
        assert!(!waiting.taken());
    }

    #[test]
    fn a_project_the_watcher_no_longer_answers_for_is_heard_as_its_letting_go_and_wakes_the_loop() {
        let (wake, woken) = mpsc::sync_channel(1);
        let (passing, heard, waiting) = passing_on(wake);

        assert!(passing.unanswered("arkham".to_string()));

        assert_eq!(
            heard.try_recv(),
            Ok((
                Teller::TheWatcherLettingGo,
                changes::Heard::Changed("arkham".to_string())
            ))
        );
        assert!(matches!(woken.try_recv(), Ok(Woken::Changed)));
        assert!(waiting.taken());
    }

    /// The producer is answered once its report is reported, so a delivery
    /// arriving after the answer settles against what the producer said.
    #[test]
    fn a_change_is_heard_and_wakes_the_loop_before_the_producer_is_answered() {
        let (wake, woken) = mpsc::sync_channel(1);
        let (passing, heard, waiting) = passing_on(wake);

        assert!(passing.report(changes::Heard::Changed("arkham".to_string())));

        assert_eq!(
            heard.try_recv(),
            Ok((
                Teller::TheWatcher,
                changes::Heard::Changed("arkham".to_string())
            ))
        );
        assert!(matches!(woken.try_recv(), Ok(Woken::Changed)));
        assert!(waiting.taken());
    }

    /// The loop hears every report as it takes a waiting change.
    #[test]
    fn changes_reported_before_the_loop_takes_them_wake_it_once() {
        let (wake, woken) = mpsc::sync_channel(8);
        let (passing, heard, waiting) = passing_on(wake);

        assert!(passing.report(changes::Heard::Changed("arkham".to_string())));
        assert!(passing.report(changes::Heard::Written("dunwich".to_string())));

        assert!(matches!(woken.try_recv(), Ok(Woken::Changed)));
        assert!(woken.try_recv().is_err());
        assert!(waiting.taken());
        while heard.try_recv().is_ok() {}
        assert!(passing.report(changes::Heard::Changed("arkham".to_string())));
        assert!(matches!(woken.try_recv(), Ok(Woken::Changed)));
    }

    /// Hearing a report again before the loop takes anything else changes
    /// nothing, so a producer reporting faster than the loop takes reports
    /// leaves at most one of each waiting.
    #[test]
    fn a_report_already_waiting_for_the_loop_is_not_passed_on_again() {
        let (wake, _woken) = mpsc::sync_channel(8);
        let (passing, heard, _waiting) = passing_on(wake);
        let arkham = || changes::Heard::Changed("arkham".to_string());

        assert!(passing.report(arkham()));
        assert!(passing.report(arkham()));
        assert!(passing.told_here().report(arkham()));

        assert_eq!(heard.try_recv(), Ok((Teller::TheWatcher, arkham())));
        assert_eq!(heard.try_recv(), Ok((Teller::AProducerHere, arkham())));
        assert!(heard.try_recv().is_err());
        assert!(passing.report(arkham()));
        assert_eq!(heard.try_recv(), Ok((Teller::TheWatcher, arkham())));
    }

    /// Producers reporting as fast as the loop takes reports would otherwise
    /// keep it from its deliveries and timers.
    #[test]
    fn the_loop_takes_only_the_reports_waiting_as_it_starts_to_take_them() {
        let (wake, _woken) = mpsc::sync_channel(8);
        let (passing, heard, _waiting) = passing_on(wake);
        let changed = |project: &str| changes::Heard::Changed(project.to_string());
        assert!(passing.report(changed("arkham")));
        assert!(passing.report(changed("dunwich")));

        let mut waiting = heard.waiting();
        assert_eq!(
            waiting.next(),
            Some((Teller::TheWatcher, changed("arkham")))
        );
        assert!(passing.report(changed("innsmouth")));
        assert_eq!(
            waiting.next(),
            Some((Teller::TheWatcher, changed("dunwich")))
        );
        assert_eq!(waiting.next(), None);

        assert_eq!(
            heard.waiting().collect::<Vec<_>>(),
            [(Teller::TheWatcher, changed("innsmouth"))]
        );
    }

    #[test]
    fn a_reporter_whose_loop_has_gone_is_told_so_even_of_a_report_still_waiting() {
        let (wake, _woken) = mpsc::sync_channel(8);
        let (passing, heard, _waiting) = passing_on(wake);
        let arkham = || changes::Heard::Changed("arkham".to_string());

        assert!(passing.report(arkham()));
        drop(heard);

        assert!(!passing.report(arkham()));
    }

    /// The loop waits for its next wake only while no change is waiting, so
    /// one waiting when none was reported would have it spin.
    #[test]
    fn a_change_waits_from_when_it_is_raised_until_it_is_taken() {
        let waiting = ChangeWaiting::default();
        assert!(!waiting.waiting());

        waiting.raise();
        assert!(waiting.waiting());

        assert!(waiting.taken());
        assert!(!waiting.waiting());
    }

    #[test]
    fn a_vouch_neither_wakes_the_loop_nor_waits_for_it() {
        let (wake, woken) = mpsc::sync_channel(1);
        let (passing, heard, waiting) = passing_on(wake);

        assert!(passing.report(changes::Heard::Covered("arkham".to_string())));

        assert_eq!(
            heard.try_recv(),
            Ok((
                Teller::TheWatcher,
                changes::Heard::Covered("arkham".to_string())
            ))
        );
        assert!(woken.try_recv().is_err());
        assert!(!waiting.taken());
    }

    #[test]
    fn starting_says_how_many_projects_whose_repositories_and_how_often() {
        assert_eq!(
            started(&Gates::default(), 1, None, None, None),
            "bdi gates: settling the gh:pr, gh:issue, gh:release, gh:run, timer and bead gates of 1 project, for every owner's repositories, \
             every 60s"
        );
        assert_eq!(
            started(
                &Gates {
                    poll_seconds: 300,
                    owners: vec!["example".to_string(), "miskatonic".to_string()],
                    ..Gates::default()
                },
                2,
                None,
                None,
                None
            ),
            "bdi gates: settling the gh:pr, gh:issue, gh:release and gh:run gates of 2 projects, for repositories owned by \
             example, miskatonic, every 300s"
        );
        assert_eq!(
            started(
                &Gates {
                    excluded_owners: vec!["miskatonic".to_string()],
                    ..Gates::default()
                },
                1,
                None,
                None,
                None
            ),
            "bdi gates: settling the gh:pr, gh:issue, gh:release, gh:run, timer and bead gates of 1 project, for every owner's repositories \
             except those owned by miskatonic, every 60s"
        );
    }

    #[test]
    fn starting_with_a_socket_says_where_producers_report() {
        assert_eq!(
            started(
                &Gates::default(),
                1,
                None,
                Some(Path::new("/run/bdi/changes.sock")),
                None
            ),
            "bdi gates: settling the gh:pr, gh:issue, gh:release, gh:run, timer and bead gates of 1 project, for every owner's repositories, \
             every 60s, reading a tracker a producer covers once it reports a change to /run/bdi/changes.sock"
        );
    }

    #[test]
    fn starting_says_where_it_hears_the_watcher() {
        assert_eq!(
            started(
                &Gates::default(),
                1,
                None,
                None,
                Some(Path::new("/run/bdi/watcher.sock"))
            ),
            "bdi gates: settling the gh:pr, gh:issue, gh:release, gh:run, timer and bead gates of 1 project, for every owner's repositories, \
             every 60s, hearing which trackers changed from a bdi watch at /run/bdi/watcher.sock whenever one runs there"
        );
    }

    #[test]
    fn a_producer_falling_silent_and_speaking_again_are_each_said() {
        assert_eq!(
            reported(&Found::Lapsed {
                project: "arkham".to_string(),
                silent_for: Duration::from_secs(60),
            })
            .as_deref(),
            Some(
                "arkham: no producer has said anything of it for 60s, so its gates are settled \
                 as last read until one does"
            )
        );
        assert_eq!(
            reported(&Found::Vouched {
                project: "arkham".to_string(),
            })
            .as_deref(),
            Some("arkham: a producer is covering it again")
        );
    }
}
