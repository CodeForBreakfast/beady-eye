//! Any executable's answers held against `bdi`'s, on one invented dataset.
//!
//! What is run is a path, its arguments, keys, and the environment the
//! dataset's own `run` script gives it. Nothing here reaches into either
//! executable, so what the other one is written in makes no difference.
//! `docs/compared-with-bdi.md` says what it has to do and what goes
//! unchecked.

pub mod json;
pub mod rarer;
pub mod tree;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::Value;

use super::invented::{self, Size};

/// Held while a dataset is written and while anything is started. A process
/// started meanwhile would hold a script open for writing, and a script held
/// so refuses to run.
static WRITING_OR_STARTING: Mutex<()> = Mutex::new(());

pub fn alone() -> MutexGuard<'static, ()> {
    WRITING_OR_STARTING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// A dataset of one comparison's own, which both executables are run on,
/// because where it is shows in what they write.
pub struct Dataset {
    directory: PathBuf,
}

impl Dataset {
    pub fn written(size: Size) -> Self {
        static WRITTEN: AtomicUsize = AtomicUsize::new(0);
        let written = WRITTEN.fetch_add(1, Ordering::Relaxed);
        let directory = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .canonicalize()
            .expect("cargo made the directory")
            .join(format!("compared-{}-{written}", std::process::id()));
        let _alone = alone();
        if directory.exists() {
            std::fs::remove_dir_all(&directory).expect("an earlier run's is ours to clear");
        }
        std::fs::create_dir(&directory).expect("the directory is ours to make");
        invented::fill(size, &directory, &directory).expect("the dataset is ours to write");
        Self { directory }
    }

    pub fn path(&self) -> &Path {
        &self.directory
    }

    pub fn projects(&self) -> Vec<String> {
        names_in(&self.directory.join("bd"))
    }

    fn calls_to(&self, project: &str) -> Vec<String> {
        names_in(&self.directory.join("bd").join(project))
    }

    /// Every call to `project`'s tracker but those for one bead's comments.
    pub fn reads_of(&self, project: &str) -> Vec<String> {
        let mut calls = self.calls_to(project);
        calls.retain(|call| !call.starts_with("comments "));
        calls
    }

    pub fn refuses(&self, project: &str, call: &str) {
        let answer = self.directory.join("bd").join(project).join(call);
        std::fs::remove_file(&answer).expect("the call is answered");
        let mut refused = answer.into_os_string();
        refused.push(".refused");
        std::fs::write(refused, "Error: the tracker cannot be reached\n")
            .expect("the refusal is ours to write");
    }

    pub fn has_no_tracker_for(&self, project: &str) {
        for call in self.calls_to(project) {
            self.refuses(project, &call);
        }
    }

    pub fn has_no_session(&self, session: &str) {
        let agents = self.directory.join("herdr/agents");
        std::fs::remove_file(agents.join(format!("{session}.json")))
            .expect("the session is there to lose");
    }

    pub fn has_no_herdr(&self) {
        let herdr = self.directory.join("herdr");
        std::fs::remove_dir_all(herdr).expect("herdr is there to lose");
    }

    /// Fail where `bd` was asked for something this has no answer to. A refusal
    /// need not show in anything an executable goes on to print or draw.
    #[track_caller]
    pub fn assert_every_call_was_answered(&self) {
        let unanswered = self.directory.join("bd-unanswered");
        if unanswered.exists() {
            let asked = std::fs::read(&unanswered).expect("the log is ours to read");
            let asked = String::from_utf8_lossy(&asked);
            panic!("bd was asked what the dataset cannot answer:\n{asked}");
        }
    }

    /// Put `change` through the file at `path`, which holds JSON.
    fn rewrites(&self, path: &str, change: impl FnOnce(&mut Value)) {
        let path = self.directory.join(path);
        let held = std::fs::read(&path).expect("the dataset has the file");
        let mut held = serde_json::from_slice(&held).expect("the file holds JSON");
        change(&mut held);
        std::fs::write(&path, held.to_string()).expect("the file is ours to write");
    }

    /// `executable` run on this dataset.
    fn run(&self, executable: &Path, arguments: &[&str]) -> Command {
        let mut run = Command::new("sh");
        run.arg(self.directory.join("run"))
            .arg(executable)
            .args(arguments);
        run
    }
}

impl Drop for Dataset {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn names_in(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .expect("the dataset has the directory")
        .map(|entry| entry.expect("an entry").file_name())
        .map(|name| name.into_string().expect("a name is text"))
        .collect();
    names.sort();
    names
}
