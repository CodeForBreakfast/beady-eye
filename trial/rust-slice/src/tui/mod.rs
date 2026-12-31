//! Where the loop, its sources and its screen are put together.
//!
//! One concern, and it is an ordering: what `bdi` starts, in the order it
//! has to start it in. `run` below says why that order is the one it is.

use anyhow::Context;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

use crate::app::{armed_unread, Arming, Asked, CameBack, Outstanding, Reading, Wanted};
use crate::clock;
use crate::config::Config;
use crate::model::snapshot::{Filter, Snapshot};
use crate::view::Notice;

#[cfg(test)]
mod fixtures;

mod drive;
mod keys;
mod leaving;
mod screen;
mod wire;

/// What the collector thread does with each thing it is asked for.
///
/// A read answers with a snapshot, and a look with one only where something
/// drawn has moved.
pub type Collecting = Box<dyn FnMut(Asked) -> Option<CameBack> + Send>;

use drive::{drive, View};
use screen::{Drawing, Screen};
use wire::wire;

/// Draw the snapshot until the user quits, re-collecting on a refresh.
///
/// `cfg` is the config the run starts on, and everything the loop is set up
/// from comes out of it: the projects drawn before any of them is read, the
/// scope the foot says the directory chose, and the `[tui]` table that says
/// how long a read may go unanswered before the project it names says its
/// rows have stopped coming rather than that they are on their way.
///
/// `arms` is asked for the projects that poll.
///
/// The screen opens on the projects the config names, before any of them has
/// been read, and every collection — the first one included — runs on a
/// worker thread and fills its project in when it comes back. So what the
/// reader gets for typing `bdi` is the forest, in the time it takes to draw
/// one, with a mark turning beside every project.
///
/// The signals are taken before the screen, and that is the whole of what
/// leaves a window in which one still kills `bdi` outright — the window
/// between this process starting and `Signals::new` returning, in which
/// nothing has been drawn and nothing has to be put back. Taking them later
/// would be worse: `Screen::showing` is what puts the terminal in raw mode,
/// and a registration racing it would leave a moment in which a signal kills
/// outright and the terminal stays as `bdi` left it.
///
/// So a `^C` while the trackers are being read is answered by closing a
/// screen rather than by there being none to close, and putting the terminal
/// back rests on `Screen`'s `Drop` — which rests in turn on the build
/// unwinding, the condition `Drop for Screen` states.
///
/// What resolving the config found this run cannot do is not handed in: it
/// rides on `cfg` and reaches the foot through the snapshot, which is also
/// what `--json` prints. What the wiring finds has no snapshot to ride on and
/// is handed to the screen directly, so the foot draws both without knowing
/// which is which.
pub fn run(
    cfg: &Config,
    filter: Filter,
    arms: Arming,
    provider: &'static str,
    collect: Collecting,
) -> anyhow::Result<()> {
    // Taken here rather than on the thread that waits on them, so that they
    // are ours before the screen is opened below. A registration racing the
    // screen would leave a moment in which the terminal is in raw mode and a
    // signal still kills outright.
    let asked_to_stop = Signals::new([SIGHUP, SIGINT, SIGTERM])
        .context("asking to be told about the signals that would otherwise kill bdi")?;
    let armed = arms(cfg);
    let projects: Vec<String> = armed
        .iter()
        .map(|project| project.project().to_string())
        .collect();
    let awaiting = Snapshot::awaiting(
        projects,
        cfg.projects_named_without_git(),
        provider,
        cfg.scope.clone(),
        filter,
        clock::now(),
    );
    let (events, ask) = wire(collect, asked_to_stop);
    eprintln!("bdi: {}", crate::view::phrase::NO_INBOUND_CHANNEL);
    // Asked for before the screen is opened, so the collection is under way
    // while ratatui is still taking the terminal, and the first frame drawn
    // already carries the mark saying every project is being read. A forest
    // of empty projects with no mark beside them would be a forest that looks
    // read and is not.
    //
    // It is this read coming back that arms every project for its first poll,
    // which is why nothing is armed here: a project armed at startup would
    // ask for a second read of what is already being collected.
    let mut outstanding = Outstanding::for_a_run(cfg.tui.unanswered_after());
    let started = clock::now();
    outstanding.ask(Wanted::Everything, started);

    let mut screen = Screen::showing(
        awaiting,
        vec![Notice::NoInboundChannel],
        Drawing::to(cfg),
        started,
    )?;
    screen.collecting(outstanding.awaited());

    drive(
        &mut screen,
        &events,
        &ask,
        outstanding,
        Reading::of(armed).unread(armed_unread(&arms, cfg)),
    )
}
