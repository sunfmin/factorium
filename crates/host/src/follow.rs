//! A program that runs on beside the app and prints as things happen (a
//! listener: `lark-cli event consume …`): its stdin held open, since such a
//! program takes its stdin's end as the signal to exit, and each line it
//! prints read as it comes. Ending it closes its stdin, then kills what is
//! left after a grace.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::fork::Alone;

/// What a followed program printed since last asked, a line each, by stream.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Printed {
    pub out: Vec<String>,
    pub err: Vec<String>,
}

/// A program followed as it runs.
pub trait Followed: Send {
    /// What it printed since last asked.
    fn take(&mut self) -> Printed;
    /// Whether it has exited, and if so its exit code (`None`: a signal).
    fn exited(&mut self) -> Option<Option<i32>>;
}

/// How long an ended program gets to exit once its stdin closes, before KILL.
const GRACE: Duration = Duration::from_secs(2);

/// A real program, started by [`start`]: none if it could not start, having said why.
struct Running {
    child: Option<Child>,
    printed: Arc<Mutex<Printed>>,
}

/// Starts `program` with `args`, its stdin a pipe held open and each line it prints kept
/// for [`Followed::take`]; one that cannot start reads as exited at once, saying why.
pub fn start(program: &str, args: &[&str]) -> Box<dyn Followed> {
    let printed = Arc::new(Mutex::new(Printed::default()));
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let child = match cmd.spawn_alone() {
        Ok(mut child) => {
            read(child.stdout.take(), printed.clone(), |p| &mut p.out);
            read(child.stderr.take(), printed.clone(), |p| &mut p.err);
            Some(child)
        }
        Err(e) => {
            printed.lock().unwrap_or_else(|p| p.into_inner()).err.push(format!("{program}: {e}"));
            None
        }
    };
    Box::new(Running { child, printed })
}

/// Reads `stream` a line at a time on a thread of its own, into what `into` names of `printed`.
fn read<R: std::io::Read + Send + 'static>(
    stream: Option<R>,
    printed: Arc<Mutex<Printed>>,
    into: fn(&mut Printed) -> &mut Vec<String>,
) {
    let Some(stream) = stream else { return };
    std::thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            into(&mut printed.lock().unwrap_or_else(|p| p.into_inner())).push(line);
        }
    });
}

impl Followed for Running {
    fn take(&mut self) -> Printed {
        std::mem::take(&mut *self.printed.lock().unwrap_or_else(|p| p.into_inner()))
    }

    fn exited(&mut self) -> Option<Option<i32>> {
        match &mut self.child {
            Some(c) => c.try_wait().ok().flatten().map(|s| s.code()),
            None => Some(None),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let Some(child) = &mut self.child else { return };
        drop(child.stdin.take());
        let at = Instant::now();
        while matches!(child.try_wait(), Ok(None)) && at.elapsed() < GRACE {
            std::thread::sleep(Duration::from_millis(20));
        }
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
