//! The scenarios of what the owner files, is told and answers: the tracker,
//! its order and Feishu (`main.rs` says how the crates divide).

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

mod across;
mod answers;
mod body;
mod brief;
mod changes;
mod comment;
mod cuts_held;
mod decided;
mod doing;
mod duplicate;
mod feishu_answers;
mod feishu_follows;
mod goal;
mod inbox;
mod issue;
mod moontractor;
mod needs;
mod not_before;
mod notices;
mod one_order;
mod order;
mod outage;
mod overrule;
mod owner_chat;
mod priority;
mod spent;
mod state;
mod steps;
mod told;
mod tracker;
mod unqueue;
mod urgent;
mod wait;
