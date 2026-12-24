//! What a forked child copies. Until it execs, a child holds a copy of every file its parent has
//! open, whichever thread opened it. So a program is started while no other is ([`Alone`]), and a
//! lock is let go for every copy of its file at once ([`Lock`]).

use std::fs::File;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::Mutex;

/// Programs started while this process starts no other, as std's method of each name does otherwise.
pub trait Alone {
    /// Starts it. On macOS std makes a pipe, then sets it to close on exec: a program another
    /// thread started in between would keep the pipe's end for as long as it ran, and who reads
    /// the pipe would wait for that program too.
    fn spawn_alone(&mut self) -> std::io::Result<Child>;
    /// Runs it to its end: what it printed, both streams kept.
    fn output_alone(&mut self) -> std::io::Result<Output>;
    /// Runs it to its end: how it ended.
    fn status_alone(&mut self) -> std::io::Result<ExitStatus>;
}

impl Alone for Command {
    #[allow(clippy::disallowed_methods)]
    fn spawn_alone(&mut self) -> std::io::Result<Child> {
        static STARTING: Mutex<()> = Mutex::new(());
        let _alone = STARTING.lock().unwrap_or_else(|p| p.into_inner());
        self.spawn()
    }

    fn output_alone(&mut self) -> std::io::Result<Output> {
        self.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn_alone()?.wait_with_output()
    }

    fn status_alone(&mut self) -> std::io::Result<ExitStatus> {
        self.spawn_alone()?.wait()
    }
}

/// An `flock` its maker took on the file, let go as this drops. Closing the file alone would leave
/// it held by the copy of a child forked meanwhile, until that child execs.
#[derive(Debug)]
pub struct Lock(pub File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}
