//! The integration tests that never start `bdi`. They link the library, so the only cost of a binary each would be the
//! link. A test that sets an environment variable does not belong here: it
//! stays alone in its own binary.

#[path = "../canned/mod.rs"]
mod canned;

mod an_open_gate_with_no_open_blocker_is_ready;
mod forest_order;
mod snapshot_json;
