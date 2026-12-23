//! rolesmith: what a role directory needs of this host (sunfmin/rolesmith).
//! Every call is `rolesmith …`, run through [`Programs`]; its command lines
//! and what its answers mean are read here and nowhere else. The scenarios'
//! stand-in is `fixture/rolesmith.rs`, held to the real one by truefit's
//! rolesmith contract (`truefit.toml`). What is done about a lack is the
//! domain's to decide.

use factorium_domain::daemon::{Lack, Lacking};
use serde_json::Value;

use crate::shell::{Programs, Said};

/// The file that makes a role directory one rolesmith checks: without it
/// the role needs nothing of the host.
pub const RECORD: &str = "rolesmith.toml";

/// The file at a repo's root that makes it a rolesmith library: its roles
/// and `global.md` reach this host's global file by [`Rolesmith::sync_global`].
pub const LIBRARY: &str = "library.toml";

/// rolesmith, reached through the programs the host runs.
pub struct Rolesmith<'a>(pub &'a dyn Programs);

impl Rolesmith<'_> {
    /// What role directory `dir` lacks (`rolesmith doctor`): `None`, nothing.
    /// A refusal that names nothing (no rolesmith, a record it cannot read)
    /// lacks rolesmith's message itself.
    pub fn doctor(&self, dir: &str) -> Option<Lacking> {
        let error = self.call(&["doctor", "--project", dir, "--json"]).err()?;
        let failed = error.missing.is_empty().then_some(error.why);
        Some(Lacking { lacks: error.missing, failed })
    }

    /// Installs the programs `dir`'s roles lack (`rolesmith tool install`),
    /// or why it failed, some perhaps installed.
    pub fn install(&self, dir: &str) -> Result<(), String> {
        self.call(&["tool", "install", "--project", dir, "--json"]).map_err(|r| r.why)
    }

    /// Brings this host's global file (`rolesmith sync --global`) to what the
    /// libraries' sources and brew's taps hold now, each source fetched first
    /// (`rolesmith source update`), as the sync fetches nothing. Or why it
    /// failed, naming the command; a failed update syncs nothing.
    pub fn sync_global(&self) -> Result<(), String> {
        for args in [&["source", "update", "--json"][..], &["sync", "--global", "--json"]] {
            let command = args[..args.len() - 1].join(" ");
            self.call(args).map_err(|r| format!("`rolesmith {command}` failed: {}", r.why))?;
        }
        Ok(())
    }

    fn call(&self, args: &[&str]) -> Result<(), Refused> {
        let said = self.0.run("rolesmith", args);
        if said.ok { Ok(()) } else { Err(refused(&said)) }
    }
}

/// A call rolesmith refused: what it names missing, and why.
struct Refused {
    missing: Vec<Lack>,
    why: String,
}

/// Its JSON error's `missing` and message, else its stderr.
fn refused(said: &Said) -> Refused {
    let answer: Value = serde_json::from_str(said.out.trim()).unwrap_or_default();
    let error = &answer["error"];
    let why = error["message"].as_str().unwrap_or(said.err.trim());
    let why = why.strip_prefix("rolesmith: ").unwrap_or(why);
    let why = if why.is_empty() { "it failed and said nothing" } else { why };
    Refused { missing: serde_json::from_value(error["missing"].clone()).unwrap_or_default(), why: why.into() }
}
