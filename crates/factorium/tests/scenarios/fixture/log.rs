//! The stand-in for macOS's `log`: `log show` prints the lines the scenario
//! put in the host's log, as `--style compact` prints those its predicate
//! picks (the memory guard's kills). The window it is asked for is the
//! adapter's to keep to, as it is of the real one's whole seconds.

use std::sync::Mutex;

use factorium::host::Said;

use super::{During, FakeHost, StandIn};

pub const LOG_FAULTS: [&str; 1] = ["log-refused"];

#[derive(Default)]
pub struct FakeLog {
    pub during: During,
    pub kept: String,
    refused: bool,
}

impl FakeLog {
    fn fault(&mut self, name: &str, on: bool) {
        assert_eq!(name, "log-refused");
        self.refused = on;
    }
}

/// What `log <args>` prints of `kept`, the host's log; `refused`, the
/// refusal macOS gives a user not in admin (it exits 77).
fn answer(kept: &str, refused: bool, args: &[&str]) -> Said {
    match args {
        ["show", ..] if refused => Said {
            ok: false,
            out: String::new(),
            err: "log: Could not open local log store: Operation not permitted\n".to_string(),
        },
        ["show", "--style", "compact", ..] => Said { ok: true, out: kept.to_string(), err: String::new() },
        _ => Said { ok: false, out: String::new(), err: format!("log: no such answer: {}", args.join(" ")) },
    }
}

impl StandIn for Mutex<FakeLog> {
    fn set_fault(&self, name: &str, on: bool) {
        self.lock().unwrap().fault(name, on);
    }

    fn run(&self, _: &FakeHost, args: &[&str], _: &[(&str, &str)]) -> Said {
        let hook = self.lock().unwrap().during.take();
        if let Some(run) = hook {
            run();
        }
        let log = self.lock().unwrap();
        answer(&log.kept, log.refused, args)
    }
}
