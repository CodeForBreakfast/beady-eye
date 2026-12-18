//! Everything `bdi` learns by running another program.
//!
//! One module for the running itself, one for each of the four programs it
//! asks, one each for what a tracker and an agent provider answer whichever
//! program it is, one for the environment each project's tracker is asked in,
//! one for what it works out where nothing configured it, one for the pane
//! text a tail shows, one for the socket a setup pokes to say a project's
//! work changed, one for a tracker's `bd serve` event stream, one for what a
//! running watcher says of each tracker, one for
//! the pull requests each tracker's gates wait on, one for what each thing a
//! pull request does means to those gates, one for the gates waiting on an
//! issue or a release, one for GitHub's webhook deliveries about pull
//! requests, one for answering HTTP requests, which both those deliveries and
//! the web view arrive by, one for the writes the terminal makes, one for
//! the comments its bead window reads, one for the pictures the bead window
//! fetches, and one for the reads of any bead a caller asks for.

pub mod agents;
pub mod bd;
pub mod changes;
pub mod comments;
pub mod discovery;
pub mod environment;
pub mod gates;
pub mod github;
pub mod hc;
pub mod herdr;
pub mod http;
pub mod panes;
pub mod picture;
pub mod pr_events;
pub mod reads;
pub mod run;
pub mod stream;
pub mod tracker;
pub mod upstream;
pub mod watched;
pub mod webhook;
pub mod worktree;
pub mod writes;
