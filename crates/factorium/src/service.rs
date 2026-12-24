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

/// Which launchd session holds the agent: `background` (`user/<uid>`,
/// `LimitLoadToSessionType` `Background`) runs with no desktop login;
/// `login` (`gui/<uid>`, `LimitLoadToSessionType` `Aqua`) runs inside the
/// desktop login session so it sees the login keychain, and ends at logout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Session {
    Background,
    Login,
}

impl Session {
    pub fn name(self) -> &'static str {
        match self {
            Session::Background => "background",
            Session::Login => "login",
        }
    }

    fn domain_kind(self) -> &'static str {
        match self {
            Session::Background => "user",
            Session::Login => "gui",
        }
    }

    fn plist_type(self) -> &'static str {
        match self {
            Session::Background => "Background",
            Session::Login => "Aqua",
        }
    }

    fn other(self) -> Session {
        match self {
            Session::Background => Session::Login,
            Session::Login => Session::Background,
        }
    }

    /// Reads the session from an installed plist's XML. `Background` is
    /// `Session::Background`; `Aqua` or no `LimitLoadToSessionType` key
    /// (as in a hand-edited plist) reads as `Session::Login`.
    fn from_plist(plist: &str) -> Option<Session> {
        if !plist.contains("<dict>") {
            return None;
        }
        let session_type = plist
            .split_once("<key>LimitLoadToSessionType</key>")
            .map(|(_, after)| after.split_once("<key>").map_or(after, |(v, _)| v))
            .and_then(|value| value.split_once("<string>"))
            .and_then(|(_, rest)| rest.split_once("</string>"))
            .map(|(v, _)| v.trim());
        Some(match session_type {
            Some("Background") => Session::Background,
            _ => Session::Login,
        })
    }
}

impl App {
    fn service_file(&self) -> PathBuf {
        self.host.home().join("Library/LaunchAgents").join(format!("{LABEL}.plist"))
    }

    /// The session recorded in the installed plist, if one is installed.
    fn installed_session(&self) -> Option<Session> {
        Session::from_plist(&std::fs::read_to_string(self.service_file()).ok()?)
    }

    /// The session this host's service uses: what the installed plist says,
    /// else `background`.
    fn service_session(&self) -> Session {
        self.installed_session().unwrap_or(Session::Background)
    }

    /// One of this user's launchd domains: `user/<uid>` for `background`,
    /// `gui/<uid>` for `login`.
    fn service_domain(&self, session: Session) -> String {
        use std::os::unix::fs::MetadataExt;
        // The data directory is this user's: factorium made it.
        let uid = std::fs::metadata(self.data().root()).map(|m| m.uid()).unwrap_or(0);
        format!("{}/{uid}", session.domain_kind())
    }

    /// launchd's name of the agent in `session`: its domain and the label.
    fn service_target(&self, session: Session) -> String {
        format!("{}/{LABEL}", self.service_domain(session))
    }

    /// The agent's target, if launchd has it loaded in either domain:
    /// the installed session's domain is checked first, then the other.
    pub(crate) fn service_loaded(&self) -> Option<String> {
        let session = self.service_session();
        let launchd = Launchctl(self.host.programs());
        [session, session.other()].into_iter().map(|s| self.service_target(s)).find(|target| launchd.loaded(target))
    }

    /// launchd's target for restarting the service: where launchd holds it now,
    /// else where the installed file puts it (`background` when none is).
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

    /// Why `session`'s domain cannot be bootstrapped right now, when `login` is
    /// requested and launchctl runs (`user/<uid>` exists) while `gui/<uid>`
    /// does not (no desktop login).
    fn domain_absent(&self, session: Session) -> Option<String> {
        if session != Session::Login {
            return None;
        }
        let launchd = Launchctl(self.host.programs());
        let gui = self.service_domain(Session::Login);
        if !launchd.loaded(&gui) && launchd.loaded(&self.service_domain(Session::Background)) {
            return Some(format!(
                "no desktop login ({gui} is absent): the service is installed for the login session; \
                 log in at the desktop, or run `factorium service install --session background`"
            ));
        }
        None
    }

    fn service_bootstrap(&self, file: &Path, session: Session) -> Result<(), Refusal> {
        let domain = self.service_domain(session);
        Launchctl(self.host.programs()).bootstrap(&domain, file).map_err(|e| match self.domain_absent(session) {
            Some(why) => Refusal::new("launchctl", format!("{why} ({e})")),
            None => Refusal::new("launchctl", e),
        })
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
        Ok(json!({
            "label": LABEL,
            "session": session.name(),
            "file": self.service_file(),
            "plist": self.service_plist(session),
        }))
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
            session_type = session.plist_type(),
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
        if let Some(why) = self.domain_absent(session) {
            return Err(Refusal::new("launchctl", why));
        }
        let file = self.service_file();
        let io = |e: std::io::Error| Refusal::new("io", format!("{}: {e}", file.display()));
        std::fs::create_dir_all(file.parent().unwrap_or(Path::new("."))).map_err(io)?;
        std::fs::write(&file, self.service_plist(session)).map_err(io)?;
        // Boot out any loaded agent in either domain first, so switching
        // sessions or reinstalling never leaves two daemons running.
        for s in [session, session.other()] {
            let target = self.service_target(s);
            if Launchctl(self.host.programs()).loaded(&target) {
                self.service_unload(&target)?;
            }
        }
        self.service_bootstrap(&file, session)?;
        let _ = std::fs::remove_file(self.data().stopped());
        Ok(json!({ "installed": file, "service": LABEL, "session": session.name() }))
    }

    /// `factorium service remove`: unloads the agent and deletes its file.
    pub fn service_remove(&self) -> Answer {
        let session = self.service_session();
        for s in [session, session.other()] {
            let target = self.service_target(s);
            if Launchctl(self.host.programs()).loaded(&target) {
                self.service_bootout(&target)?;
            }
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
