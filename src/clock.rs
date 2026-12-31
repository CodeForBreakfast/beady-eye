//! The wall clock, which every other module reads through [`now`].
//!
//! It can be told to stand at one instant, so that two runs over the same
//! input write the same output. Only the time `bdi` reads stands still.
//! Timeouts run on `std::time::Instant` and go on as they were.

use std::sync::OnceLock;
use std::time::Duration;

use anyhow::Context;
use chrono::{DateTime, Utc};

/// The variable naming the instant the clock stands at, written as RFC 3339.
const STANDS_AT: &str = "BDI_CLOCK_STANDS_AT";

static STANDING_AT: OnceLock<DateTime<Utc>> = OnceLock::new();

pub fn now() -> DateTime<Utc> {
    STANDING_AT.get().copied().unwrap_or_else(Utc::now)
}

/// Whether the clock stands still, so that a wait measured by it never ends.
pub fn stands_still() -> bool {
    STANDING_AT.get().is_some()
}

/// How long to sleep for something the clock reaches in `due_in`. A clock that
/// stands still never reaches what is ahead of it, so a loop sleeping for that
/// would find the same time left whenever it woke.
pub fn sleeps_for(due_in: Option<Duration>) -> Option<Duration> {
    due_in.filter(|wait| wait.is_zero() || !stands_still())
}

/// Stop the clock at the instant the environment names, where it names one.
pub fn stop_where_the_environment_says() -> anyhow::Result<()> {
    let Some(written) = std::env::var_os(STANDS_AT) else {
        return Ok(());
    };
    let written = written.to_string_lossy();
    let at = DateTime::parse_from_rfc3339(&written)
        .with_context(|| format!("{STANDS_AT} holds {written:?}, which is not an RFC 3339 time"))?;
    STANDING_AT.get_or_init(|| at.to_utc());
    Ok(())
}

/// Refuse to run `command`, which goes on running and so needs a clock that
/// moves, where the environment has stopped it.
pub fn refuse_to_stand_still_for(command: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !stands_still(),
        "bdi {command} needs a clock that moves, so it does not start while {STANDS_AT} is set"
    );
    Ok(())
}
