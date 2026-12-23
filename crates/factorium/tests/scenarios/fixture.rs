//! The one fixture every scenario uses. It drives `App` as the CLI does and
//! reads only what the CLI would print (docs/adr/0032). Git is real — a bare
//! remote and a clone per repo, copied from one made per run. The readings
//! and the processes are stand-ins the scenario moves; the backend, brew and
//! stablehand are programs whose answers it gives, so what the app makes of
//! them runs as for real. Time moves when the scenario moves it.
//!
//! What a scenario does is a step here, and what it reads a reader here,
//! each written once: a scenario file holds its tests and imports from no
//! other scenario file.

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

mod binary;
mod db;
mod fakes;
mod feishu;
mod heavy;
mod hosts;
mod kept_trace;
mod line_trace;
mod read;
mod said;
mod sessions;
mod steps;
mod trace;
mod world;

pub use binary::*;
pub use fakes::{
    FakeHost,
    backend::*,
    brew::{installing, link_bin, unlinked},
    lark::OWNER,
};
pub use feishu::*;
pub use heavy::*;
pub use kept_trace::*;
pub use read::*;
pub use sessions::*;
pub use steps::*;
pub use world::*;
