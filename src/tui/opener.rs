//! Opening a link a reader pressed in the bead window, with the program the
//! system opens links with.
//!
//! No escape sequence asks a terminal to open a link, so a press by key has
//! to hand it to a program. That program runs where `bdi` runs, which over
//! ssh is not where the reader is.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread;

/// Where a link the reader pressed is handed to be opened.
pub(super) trait Opens {
    /// Open `url`, saying why not where the opener could not be started.
    fn open(&self, url: &str) -> io::Result<()>;
}

/// The program the system opens a link with.
#[cfg(target_os = "macos")]
const OPENER: &str = "open";
#[cfg(not(target_os = "macos"))]
const OPENER: &str = "xdg-open";

/// The system's own opener, started apart from the terminal `bdi` draws on.
pub(super) struct SystemOpener;

impl Opens for SystemOpener {
    /// The opener reads nothing from the terminal and writes nothing to it,
    /// which `bdi` holds in raw mode, and it runs in a process group of its
    /// own so the terminal's job control never stops it. It is waited on
    /// apart, so it leaves no zombie behind and the screen never waits on it.
    fn open(&self, url: &str) -> io::Result<()> {
        let mut opener = Command::new(OPENER)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        thread::spawn(move || opener.wait());
        Ok(())
    }
}
