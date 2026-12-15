//! The scenarios of a worker: its session, its terminal, its worktree and
//! the watch over it (`main.rs` says how the crates divide).

// What one crate's scenarios leave unused, another's use.
#[allow(dead_code, unused_imports, unused_macros)]
#[macro_use]
mod fixture;

mod kept;
mod one_harness;
mod outbox;
mod parked;
mod pick;
mod terminals;
mod unseen;
mod watch;
