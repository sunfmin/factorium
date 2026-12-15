//! Scenarios: each drives `App` as the CLI does and reads only what the CLI
//! would print, through the one fixture (`fixture.rs`). Each file holds its
//! tests.

/// Runs each `async` block at once, each on a thread and runtime of its own,
/// as [`fixture::each`] does.
macro_rules! at_once {
    ($($case:expr),+ $(,)?) => {
        std::thread::scope(|s| {
            let running = [$(s.spawn(|| $crate::fixture::block_on($case))),+];
            for r in running {
                if let Err(panic) = r.join() {
                    std::panic::resume_unwind(panic);
                }
            }
        })
    };
}

// The command line's topics, compiled in `manual`, name it.
agent_help::binary!("factorium");

mod fixture;

mod accounts;
mod across;
mod admission;
mod answers;
mod apart;
mod base;
mod beside;
mod binary;
mod body;
mod bounds;
mod brief;
mod bump;
mod changes;
mod comment;
mod daemon;
mod decided;
mod doing;
mod down;
mod duplicate;
mod feishu_answers;
mod feishu_follows;
mod finish;
mod fits;
mod fixtures;
mod gate_needs;
mod global_sync;
mod goal;
mod harnesses;
mod heavy;
mod idle;
mod in_line;
mod inbox;
mod issue;
mod kept;
mod kit;
mod landing_first;
mod limit;
mod line;
mod lines;
mod manual;
mod memguard;
mod moved;
mod mutants;
mod needs;
mod next;
mod not_before;
mod notices;
mod on;
mod one_cut;
mod one_harness;
mod one_list;
mod one_order;
mod order;
mod outage;
mod outbox;
mod overrule;
mod owner_chat;
mod parked;
mod path;
mod pick;
mod picked;
mod place;
mod priority;
mod program;
mod proof;
mod queue;
mod readings;
mod release;
mod resource;
mod review;
mod snapshot_codes;
mod spent;
mod stacked;
mod stale;
mod stall;
mod start;
mod state;
mod steps;
mod tasks_window;
mod terminals;
mod tmp_left;
mod told;
mod tracker;
mod unqueue;
mod unseen;
mod upgrade;
mod urgent;
mod wait;
mod watch;
mod work_dirs;
