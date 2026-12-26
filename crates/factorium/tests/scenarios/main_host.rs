//! The scenarios of the host, its engines and the program itself (`main.rs`
//! says how the crates divide).

// The command line's topics, compiled in `cli`, name it.
agent_help::binary!("factorium");

// What one crate's scenarios leave unused, another's use.
#[allow(dead_code, unused_imports, unused_macros)]
#[macro_use]
mod fixture;

// The command line itself, as the binary compiles it; scenarios that read
// what a command's own arguments decide run its `answer` here.
#[allow(dead_code)]
#[path = "../../src/cli.rs"]
mod cli;

mod accounts;
mod accounts_read;
mod admission;
mod apart;
mod binary;
mod bounds;
mod down;
mod fixtures;
mod global_sync;
mod harnesses;
mod heavy;
mod kit;
mod landing_first;
mod limit;
mod lines;
mod manual;
mod memguard;
mod moved;
mod on;
mod own_tmp;
mod picked;
mod place;
mod program;
mod proof;
mod readings;
mod release;
mod resource;
mod review;
mod sleep;
mod snapshot_codes;
mod stale;
mod start;
mod tmp_left;
mod upgrade;
