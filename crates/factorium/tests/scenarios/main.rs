//! Scenarios: each drives `App` as the CLI does and reads only what the CLI
//! would print, through the one fixture (`fixture.rs`). Each file holds its
//! tests, and is a module of one of four crates, so that no one compile
//! holds them all in memory (docs/adr/0032). This one: a checkout's line and
//! the ticks that move it, from a landing to the cut. `main_worker.rs`: a
//! worker, its session and its worktree. `main_owner.rs`: what the owner
//! files, is told and answers. `main_host.rs`: the host, its engines and the
//! program itself.

// What one crate's scenarios leave unused, another's use.
#[allow(dead_code, unused_imports, unused_macros)]
#[macro_use]
mod fixture;

mod base;
mod beside;
mod bump;
mod cut_no_room;
mod cut_wait;
mod daemon;
mod finish;
mod fits;
mod gate_ended;
mod gate_needs;
mod idle;
mod in_line;
mod line;
mod mutants;
mod next;
mod one_cut;
mod one_list;
mod path;
mod push_refused;
mod queue;
mod stacked;
mod stall;
mod starting;
mod tasks_window;
mod work_dirs;
