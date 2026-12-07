//! The stand-in for macOS's `log`: `log show` prints the lines the scenario
//! put in the host's log, as `--style compact` prints those its predicate
//! picks (the memory guard's kills). The window it is asked for is the
//! adapter's to keep to, as it is of the real one's whole seconds.

use factorium::host::Said;

/// What `log <args>` prints of `kept`, the host's log.
pub fn answer(kept: &str, args: &[&str]) -> Said {
    match args {
        ["show", "--style", "compact", ..] => Said { ok: true, out: kept.to_string(), err: String::new() },
        _ => Said { ok: false, out: String::new(), err: format!("log: no such answer: {}", args.join(" ")) },
    }
}
