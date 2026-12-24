//! The daemon as a launchd agent: its definition, filled in from the
//! installing shell, and the launchctl calls that load and unload it. launchd
//! keeps it running; a cut's restart execs in place, as the same pid, so
//! launchd keeps tracking it.

use std::path::{Path, PathBuf};

use factorium_host::Launchctl;
use serde_json::json;

use crate::{Answer, App, Refusal};

/// The agent's label, and its file's name in ~/Library/LaunchAgents.
pub const LABEL: &str = "com.github.sunfmin.factorium";

const PROXY_VARS: [&str; 8] =
    ["http_proxy", "https_proxy", "all_proxy", "no_proxy", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"];

/// How long install waits for launchd to drop an agent it booted out, in
/// tenths of a second: bootout of a running job returns before launchd has
/// dropped it (1.24 s seen), and a bootstrap inside that window fails.
const DROP_TENTHS: u32 = 100;

/// Launchd session: `background` (`user/<uid>`, `Background`) runs with no
/// desktop login; `login` (`gui/<uid>`, `Aqua`) sees the login keychain and
/// ends at logout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Session {
    Background,
    Login,
}

impl Session {
    /// `(cli_name, domain_kind, plist_type, other)`.
    fn spec(self) -> (&'static str, &'static str, &'static str, Session) {
        match self {
            Session::Background => ("background", "user", "Background", Session::Login),
            Session::Login => ("login", "gui", "Aqua", Session::Background),
        }
    }

    /// Reads the session from an installed plist: `Background` is `Background`;
    /// `Aqua` or no `LimitLoadToSessionType` key (hand-edited) is `Login`.
    fn from_plist(plist: &str) -> Option<Session> {
        if !plist.contains("<dict>") {
            return None;
        }
        let bg = plist.split_once("<key>LimitLoadToSessionType</key>").is_some_and(|(_, s)| {
            let s = s.split_once("<key>").map_or(s, |(v, _)| v);
            s.split_once("<string>")
                .and_then(|(_, s)| s.split_once("</string>"))
                .is_some_and(|(v, _)| v.trim() == "Background")
        });
        Some(if bg { Session::Background } else { Session::Login })
    }
}

impl App {
    fn service_file(&self) -> PathBuf {
        self.host.home().join("Library/LaunchAgents").join(format!("{LABEL}.plist"))
    }

    /// The session recorded in the installed plist, else `background`.
    fn service_session(&self) -> Session {
        std::fs::read_to_string(self.service_file())
            .ok()
            .as_deref()
            .and_then(Session::from_plist)
            .unwrap_or(Session::Background)
    }

    /// One of this user's launchd domains, `user/<uid>` or `gui/<uid>`.
    fn service_domain(&self, session: Session) -> String {
        use std::os::unix::fs::MetadataExt;
        // The data directory is this user's: factorium made it.
        let uid = std::fs::metadata(self.data().root()).map(|m| m.uid()).unwrap_or(0);
        format!("{}/{uid}", session.spec().1)
    }

    /// launchd's name of the agent in `session`: its domain and the label.
    fn service_target(&self, session: Session) -> String {
        format!("{}/{LABEL}", self.service_domain(session))
    }

    fn loaded_targets(&self, session: Session) -> impl Iterator<Item = String> {
        let launchd = Launchctl(self.host.programs());
        [session, session.spec().3].into_iter().map(|s| self.service_target(s)).filter(move |t| launchd.loaded(t))
    }

    /// The agent's target, if launchd has it loaded in either domain.
    pub(crate) fn service_loaded(&self) -> Option<String> {
        self.loaded_targets(self.service_session()).next()
    }

    /// launchd's target for restarting the service: loaded domain, else installed.
    pub(crate) fn service_kickstart_target(&self) -> String {
        self.service_loaded().unwrap_or_else(|| self.service_target(self.service_session()))
    }

    /// Unloads the agent, and keeps that it was stopped on purpose, so that
    /// no command loads it back ([`Self::service_revive`]) before an install.
    pub(crate) fn service_stop(&self, target: &str) -> Answer {
        self.service_bootout(target)?;
        let _ = std::fs::write(self.data().stopped(), "");
        Ok(json!({ "stopped": true, "service": LABEL, "again": "factorium service install" }))
    }

    fn service_bootout(&self, target: &str) -> Result<(), Refusal> {
        Launchctl(self.host.programs()).bootout(target).map_err(crate::fail("launchctl"))
    }

    fn check_domain(&self, session: Session, err: Option<String>) -> Result<(), Refusal> {
        let launchd = Launchctl(self.host.programs());
        let gui = self.service_domain(Session::Login);
        if session == Session::Login
            && !launchd.loaded(&gui)
            && launchd.loaded(&self.service_domain(Session::Background))
        {
            let tail = err.map_or_else(String::new, |e| format!(" ({e})"));
            return Err(Refusal::new(
                "launchctl",
                format!(
                    "no desktop login ({gui} is absent): the service is installed for the login session; \
                     log in at the desktop, or run `factorium service install --session background`{tail}"
                ),
            ));
        }
        err.map_or(Ok(()), |e| Err(Refusal::new("launchctl", e)))
    }

    fn service_bootstrap(&self, file: &Path, session: Session) -> Result<(), Refusal> {
        let domain = self.service_domain(session);
        Launchctl(self.host.programs()).bootstrap(&domain, file).or_else(|e| self.check_domain(session, Some(e)))
    }

    /// Loads the installed agent again when launchd lost it: a boot loads no
    /// Background agent from ~/Library/LaunchAgents into `user/<uid>`, at
    /// boot or at a login, and only root's jobs run before one
    /// (factorium#287); a Login agent loads into `gui/<uid>` once a desktop
    /// login exists. Answers its target when it loaded it; nothing when
    /// none is installed, launchd holds it, a daemon runs, or `stop` stopped it.
    pub fn service_revive(&self) -> Result<Option<String>, Refusal> {
        let file = self.service_file();
        // In this order: the launchctl call last, as the dearest.
        if !file.exists()
            || self.data().stopped().exists()
            || self.daemon_pid().is_some()
            || self.service_loaded().is_some()
        {
            return Ok(None);
        }
        let session = self.service_session();
        self.service_bootstrap(&file, session)?;
        Ok(Some(self.service_target(session)))
    }

    /// Boots `target` out and waits, within a bound, until launchd no longer
    /// finds it, so the bootstrap that follows does not meet it (factorium#215).
    fn service_unload(&self, target: &str) -> Result<(), Refusal> {
        self.service_bootout(target)?;
        for waited in 0..=DROP_TENTHS {
            if !Launchctl(self.host.programs()).loaded(target) {
                return Ok(());
            }
            if waited < DROP_TENTHS {
                self.host.clock().wait(100);
            }
        }
        let secs = DROP_TENTHS / 10;
        Err(Refusal::new("launchctl", format!("launchd still holds {target} {secs} s after its bootout")))
    }

    /// `factorium service show`: the definition this shell would install.
    pub fn service_show(&self, session: Option<Session>) -> Answer {
        let session = session.unwrap_or_else(|| self.service_session());
        Ok(
            json!({ "label": LABEL, "session": session.spec().0, "file": self.service_file(), "plist": self.service_plist(session) }),
        )
    }

    fn service_plist(&self, session: Session) -> String {
        // As Homebrew links it, so the agent outlives upgrades; else as it is.
        let exe = self.linked().or_else(|| std::env::current_exe().ok()).unwrap_or_else(|| PathBuf::from("factorium"));
        let mut path: Vec<PathBuf> = Vec::new();
        for d in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
            if d.is_absolute() && d.is_dir() && !path.contains(&d) {
                path.push(d);
            }
        }
        let path = std::env::join_paths(path).unwrap_or_default();
        let mut proxies = String::new();
        for key in PROXY_VARS {
            if let Ok(value) = std::env::var(key)
                && !value.is_empty()
            {
                proxies.push_str(&format!("\n\t\t<key>{key}</key>\n\t\t<string>{}</string>", escape(&value)));
            }
        }
        format!(
            include_str!("../../../packaging/factorium.plist"),
            label = LABEL,
            program = escape(&exe.to_string_lossy()),
            path = escape(&path.to_string_lossy()),
            db = escape(&self.db.to_string_lossy()),
            proxies = proxies,
            session_type = session.spec().2,
            log = escape(&self.data().log().to_string_lossy()),
        )
    }

    /// `factorium service install`: writes the agent shown by `service show`
    /// and loads it in place of one loaded before.
    pub fn service_install(&self, session: Option<Session>) -> Answer {
        if self.service_loaded().is_none() && self.daemon_pid().is_some() {
            return Err(Refusal::new("running", "a daemon runs by hand: `factorium stop` it first"));
        }
        let session = session.unwrap_or_else(|| self.service_session());
        self.check_domain(session, None)?;
        let file = self.service_file();
        let io = |e: std::io::Error| Refusal::new("io", format!("{}: {e}", file.display()));
        std::fs::create_dir_all(file.parent().unwrap_or(Path::new("."))).map_err(io)?;
        std::fs::write(&file, self.service_plist(session)).map_err(io)?;
        for target in self.loaded_targets(session) {
            self.service_unload(&target)?;
        }
        self.service_bootstrap(&file, session)?;
        let _ = std::fs::remove_file(self.data().stopped());
        Ok(json!({ "installed": file, "service": LABEL, "session": session.spec().0 }))
    }

    /// `factorium service remove`: unloads the agent and deletes its file.
    pub fn service_remove(&self) -> Answer {
        for target in self.loaded_targets(self.service_session()) {
            self.service_bootout(&target)?;
        }
        let file = self.service_file();
        let removed = std::fs::remove_file(&file).is_ok();
        let _ = std::fs::remove_file(self.data().stopped());
        Ok(json!({ "removed": removed, "file": file }))
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
