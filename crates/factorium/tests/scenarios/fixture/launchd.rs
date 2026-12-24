//! launchd's agents as launchctl finds them in this user's domains.

use std::sync::Mutex;

use factorium::host::Said;

use super::{During, FakeHost, StandIn};

/// The failures the stand-in launchctl answers when asked (truefit.toml's
/// launchctl `faults`, named by `TRUEFIT_FAULT` to `standin fake`):
/// `bootstrap-refused`, every `bootstrap` refused (`Input/output error`),
/// as real launchd refuses one of a label it already holds.
pub const LAUNCHCTL_FAULTS: [&str; 1] = ["bootstrap-refused"];

#[derive(Default)]
pub struct FakeLaunchd {
    pub during: During,
    /// The agents launchd has loaded, as `<domain>/<uid>/<label>`.
    pub service: Vec<String>,
    /// How many prints after its bootout still find an agent, as launchd
    /// still holds a running one a moment after bootout returns.
    pub lingers: usize,
    /// Agents booted out that launchd still holds: prints left that find them.
    pub dropping: Vec<(String, usize)>,
    /// While set, no desktop login session exists (`gui/<uid>` is absent).
    pub no_gui: bool,
    /// While set, launchd refuses every bootstrap (`bootstrap-refused`).
    bootstrap_refused: bool,
}

impl FakeHost {
    /// Whether launchd has factorium's agent loaded in this user's `domain` (`user`, `gui`).
    pub fn loaded_in(&self, domain: &str) -> bool {
        let target = self.service_target(domain);
        self.programs.launchd.lock().unwrap().service.contains(&target)
    }

    /// Whether launchd has factorium's agent loaded in this user's domain (`user/<uid>`).
    pub fn loaded(&self) -> bool {
        self.loaded_in("user")
    }

    /// factorium's agent's name in this user's `domain` (`user`, `gui`).
    pub fn service_target(&self, domain: &str) -> String {
        use std::os::unix::fs::MetadataExt;
        format!("{domain}/{}/com.github.sunfmin.factorium", std::fs::metadata(&self.root).unwrap().uid())
    }
}

impl FakeLaunchd {
    pub fn fault(&mut self, name: &str, on: bool) {
        assert_eq!(name, "bootstrap-refused");
        self.bootstrap_refused = on;
    }
}

/// Whether the agent's file at `file` is a job of the Background session.
fn background(file: &str) -> bool {
    let plist = std::fs::read_to_string(file).unwrap_or_default();
    let Some((_, after)) = plist.split_once("<key>LimitLoadToSessionType</key>") else {
        return false;
    };
    let value = after.split_once("<key>").map_or(after, |(v, _)| v);
    let Some((_, rest)) = value.split_once("<string>") else {
        return false;
    };
    rest.split_once("</string>").is_some_and(|(v, _)| v.trim() == "Background")
}

/// The label a launchd agent's file at `file` names.
fn label_of(file: &str) -> Option<String> {
    let plist = std::fs::read_to_string(file).ok()?;
    let (_, after) = plist.split_once("<key>Label</key>")?;
    let (_, rest) = after.split_once("<string>")?;
    rest.split_once("</string>").map(|(l, _)| l.to_string())
}

impl StandIn for Mutex<FakeLaunchd> {
    fn set_fault(&self, name: &str, on: bool) {
        self.lock().unwrap().fault(name, on);
    }

    fn run(&self, host: &FakeHost, args: &[&str], _: &[(&str, &str)]) -> Said {
        let hook = self.lock().unwrap().during.take();
        if let Some(run) = hook {
            run();
        }
        // As launchd: this user's domains, an agent by the label its
        // file names; `user/<uid>` takes only a Background job, `gui/<uid>`
        // takes a login job (Aqua or no LimitLoadToSessionType) while a
        // desktop login exists.
        use std::os::unix::fs::MetadataExt;
        let uid = std::fs::metadata(&host.root).unwrap().uid();
        let user_domain = format!("user/{uid}");
        let gui_domain = format!("gui/{uid}");

        let mut state = self.lock().unwrap();
        let FakeLaunchd { service: loaded, dropping, lingers, no_gui, bootstrap_refused, .. } = &mut *state;
        let held = |t: &str, dropping: &[(String, usize)]| dropping.iter().any(|(x, _)| x == t);
        let ok = match args {
            ["print", t] if *t == user_domain => true,
            ["print", t] if *t == gui_domain => !*no_gui,
            ["print", t] => {
                let found = loaded.iter().any(|x| x == t) || held(t, dropping);
                if let Some(i) = dropping.iter().position(|(x, _)| x == t) {
                    dropping[i].1 -= 1;
                    if dropping[i].1 == 0 {
                        dropping.remove(i);
                    }
                }
                found
            }
            ["bootstrap", ..] if *bootstrap_refused => false,
            ["bootstrap", d, file] if *d == user_domain && background(file) => {
                match label_of(file).map(|l| format!("{d}/{l}")) {
                    Some(t) if !loaded.contains(&t) && !held(&t, dropping) => {
                        loaded.push(t);
                        true
                    }
                    _ => false,
                }
            }
            ["bootstrap", d, file] if *d == gui_domain && !*no_gui && !background(file) => {
                match label_of(file).map(|l| format!("{d}/{l}")) {
                    Some(t) if !loaded.contains(&t) && !held(&t, dropping) => {
                        loaded.push(t);
                        true
                    }
                    _ => false,
                }
            }
            ["bootout", t] => match loaded.iter().position(|x| x == t) {
                Some(i) => {
                    let t = loaded.remove(i);
                    let lingers = *lingers;
                    if lingers > 0 {
                        dropping.push((t, lingers));
                    }
                    true
                }
                None => false,
            },
            _ => false,
        };
        let err = if ok {
            String::new()
        } else if *no_gui && matches!(args, ["print", d] | ["bootstrap", d, _] if *d == gui_domain) {
            format!("Could not find domain for user gui: {uid}")
        } else {
            "Input/output error".into()
        };
        Said { ok, out: String::new(), err }
    }
}
