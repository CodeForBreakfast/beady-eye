//! Everything `bdi` learns by running another program.
//!
//! One module for the running itself, one for each of the programs it asks
//! for beads and agents, one each for what a tracker and an agent provider answer whichever
//! program it is, one for the environment each project's tracker is asked in,
//! and one for what it works out where nothing configured it.

pub mod agents;
pub mod bd;
pub mod discovery;
pub mod environment;
pub mod herdr;
pub mod run;
pub mod tracker;
pub mod worktree;
