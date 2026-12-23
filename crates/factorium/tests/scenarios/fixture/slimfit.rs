//! slimfit listings, help and refusals.

use std::collections::BTreeMap;
use std::sync::Mutex;

use factorium::host::Said;

use super::{During, FakeHost, StandIn};

/// The failures the stand-in slimfit answers when asked (truefit.toml's
/// slimfit `faults`, named by `TRUEFIT_FAULT` to `standin fake`), each as
/// slimfit 0.1.56 answers it: `function-refused`, every `check --mutants
/// --function` listing refused (exit 2), as one of a change whose source
/// its mutation tool cannot parse.
pub const SLIMFIT_FAULTS: [&str; 1] = ["function-refused"];

/// slimfit's refusal of a `--function` listing (`function-refused`).
const SLIMFIT_FUNCTION_REFUSED: &str = r#"{"error": [{"fault": "suite rust: its mutation tool listed no mutants of the change; the command's log ends:\nError: failed to parse src/lib.rs", "fix": "fix the command's failure in its log .slimfit/out/rust/mutants-list.log"}]}"#;

#[derive(Default)]
pub struct FakeSlimfit {
    /// Before the next mutants listing answers.
    pub during: During,
    /// Whole command line, else `check --growth` for a `--growth` check, else
    /// subcommand, to what it prints.
    pub answers: BTreeMap<String, String>,
    /// Not on PATH: no command of it starts.
    pub missing: bool,
    function_refused: bool,
}

impl FakeSlimfit {
    pub fn fault(&mut self, name: &str, on: bool) {
        assert_eq!(name, "function-refused");
        self.function_refused = on;
    }
}

impl StandIn for Mutex<FakeSlimfit> {
    fn set_fault(&self, name: &str, on: bool) {
        self.lock().unwrap().fault(name, on);
    }

    fn run(&self, _: &FakeHost, args: &[&str], _: &[(&str, &str)]) -> Said {
        if args.contains(&"--function") && self.lock().unwrap().function_refused {
            return Said { ok: false, out: SLIMFIT_FUNCTION_REFUSED.into(), err: String::new() };
        }
        if args.contains(&"--mutants") {
            let hook = self.lock().unwrap().during.take();
            if let Some(run) = hook {
                run();
            }
        }
        if self.lock().unwrap().missing {
            let err = "slimfit: No such file or directory (os error 2)".into();
            return Said { ok: false, out: String::new(), err };
        }
        let said = &self.lock().unwrap().answers;
        // A refusal is printed as slimfit prints one: `{"error": …}`, exit 2.
        // `check --growth` answers apart from the listing, as slimfit does.
        let growth = args.contains(&"--growth").then(|| said.get("check --growth")).flatten();
        let out = said.get(&args.join(" ")).or(growth).or_else(|| said.get(args[0])).cloned();
        let ok = out.as_ref().is_some_and(|o| !o.starts_with(r#"{"error""#));
        Said { ok, out: out.unwrap_or_default(), err: "slimfit: no such answer".into() }
    }
}
