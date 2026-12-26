//! The stand-in for macOS's `pmset`: `pmset -g ps` prints the power source
//! configured by the scenario (defaults to AC Power).

use std::sync::Mutex;

use factorium::host::Said;

use super::{FakeHost, StandIn};

pub const PMSET_FAULTS: [&str; 1] = ["pmset-refused"];

pub struct FakePmset {
    pub ps: String,
    refused: bool,
}

impl Default for FakePmset {
    fn default() -> Self {
        FakePmset { ps: "Now drawing from 'AC Power'\n".into(), refused: false }
    }
}

impl FakePmset {
    pub fn battery(&mut self, charge: &str) {
        self.ps = format!(
            "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t{charge}; discharging; (no estimate) present: true\n"
        );
    }

    fn fault(&mut self, name: &str, on: bool) {
        assert_eq!(name, "pmset-refused");
        self.refused = on;
    }
}

impl StandIn for Mutex<FakePmset> {
    fn set_fault(&self, name: &str, on: bool) {
        self.lock().unwrap().fault(name, on);
    }

    fn run(&self, _: &FakeHost, args: &[&str], _: &[(&str, &str)]) -> Said {
        let pm = self.lock().unwrap();
        if pm.refused {
            return Said { ok: false, out: String::new(), err: "pmset: refused\n".into() };
        }
        match args {
            ["-g", "ps"] => Said { ok: true, out: pm.ps.clone(), err: String::new() },
            _ => Said { ok: false, out: String::new(), err: format!("pmset: no such answer: {}", args.join(" ")) },
        }
    }
}
