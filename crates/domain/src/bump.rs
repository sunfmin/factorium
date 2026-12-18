//! A checkout that pins another checkout by git rev: once that one moves
//! past the pin (its latest cut, where it declares a cut; else its base
//! tip), the dependent gets one issue to bump it. What is read here is the
//! dependent's `Cargo.toml`; what is decided is which pins name which repo,
//! what the pin moves to, and the issue's words. Flux, no checkout, is
//! followed at the rev the host's flux-toolchain was built from ([`flux`]).

use serde::Serialize;

use crate::line::Made;

/// A git dependency pinned to a revision: its repo's URL and the rev.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Pin {
    pub url: String,
    pub rev: String,
}

/// The git dependencies `Cargo.toml` pins by `rev`, wherever they are
/// declared (a crate's or the workspace's, a target's), each once.
pub fn pins(cargo_toml: &str) -> Vec<Pin> {
    fn walk(v: &toml::Value, into: &mut Vec<Pin>) {
        let Some(t) = v.as_table() else { return };
        if let (Some(url), Some(rev)) = (t.get("git").and_then(|g| g.as_str()), t.get("rev").and_then(|r| r.as_str())) {
            let pin = Pin { url: url.into(), rev: rev.into() };
            if !into.contains(&pin) {
                into.push(pin);
            }
        }
        t.values().for_each(|v| walk(v, into));
    }
    let mut all = Vec::new();
    walk(&cargo_toml.parse().unwrap_or(toml::Value::Boolean(false)), &mut all);
    all
}

/// Whether two remote URLs name the same repo: the scheme, a user, a
/// trailing `.git` or `/` and the case aside, and `host:path` read as
/// `host/path`, so `git@github.com:o/r.git` is `https://github.com/o/r`.
pub fn same_repo(a: &str, b: &str) -> bool {
    fn plain(u: &str) -> String {
        let u = u.split_once("://").map_or(u, |(_, rest)| rest);
        let u = u.split_once('@').map_or(u, |(_, rest)| rest);
        let u = u.trim_end_matches('/');
        u.strip_suffix(".git").unwrap_or(u).replacen(':', "/", 1).to_lowercase()
    }
    plain(a) == plain(b)
}

/// What a pin of a dependency is moved to: its base tip, or, where it
/// declares a `[cut]`, its latest cut, so a library factorium releases is
/// followed at its releases, not at every landing (docs/adr/0050-a-dependency-that-cuts-is-followed-at-its-cuts.md).
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Tip(String),
    Cut(Made),
}

impl Target {
    /// The commit the pin moves to.
    pub fn commit(&self) -> &str {
        match self {
            Target::Tip(tip) => tip,
            Target::Cut(cut) => &cut.commit,
        }
    }
}

/// What a dependency pinned at `pin`, its base at `tip`, is bumped to:
/// where it declares a cut (`cuts`), its `latest` cut, none before its
/// first; else its base tip. None while the pin is that commit already;
/// whether the pin is behind it is git's to say.
pub fn target(pin: &str, tip: &str, cuts: bool, latest: Option<&Made>) -> Option<Target> {
    let target = match (cuts, latest) {
        (false, _) => Target::Tip(tip.into()),
        (true, Some(cut)) => Target::Cut(cut.clone()),
        (true, None) => return None,
    };
    (target.commit() != pin).then_some(target)
}

/// How every bump issue of `dep` is titled, before its target: each kind's,
/// so one open of either kind stops another of `dep`.
fn titled(dep: &str) -> [String; 2] {
    [format!("Bump {dep} to its base tip"), format!("Bump {dep} to its cut ")]
}

/// Whether one of the `open` issues' titles is a bump of `dep`.
pub fn open(dep: &str, open: &[(u64, String)]) -> bool {
    let titles = titled(dep);
    open.iter().any(|(_, t)| titles.iter().any(|p| t.starts_with(p.as_str())))
}

/// The bump issue of `dep`, pinned at `rev`, to `to`, with its landings
/// since the pin (newest first): its title and body. Where its cut installs
/// a `formula`, `dep` is a tool with a program of that name, whose own help
/// on moving its pin the body says to read first.
pub fn issue(dep: &str, rev: &str, to: &Target, landings: &[String], formula: Option<&str>) -> (String, String) {
    let [tip_title, cut_title] = titled(dep);
    let (title, at) = match to {
        Target::Tip(tip) => (format!("{tip_title} ({tip})"), format!("{dep}'s base is at {tip}")),
        Target::Cut(Made { version, commit }) => {
            (format!("{cut_title}{version} ({commit})"), format!("{dep}'s latest cut {version} is at {commit}"))
        }
    };
    let to = to.commit();
    let manual = formula.and_then(|f| f.rsplit('/').next()).map_or(String::new(), |program| {
        format!(
            "If `{program} --help` lists a topic on moving its pin (a `bump`), run it first and follow its steps.\n\n"
        )
    });
    let body = format!(
        "This checkout pins {dep} at {rev}; {at}, {} landing(s) on:\n\n{}\n\n\
         {manual}Move the pin to {to}, adapt, and file an issue in {dep} for anything it should fix itself.",
        landings.len(),
        landings.iter().map(|l| format!("- {l}")).collect::<Vec<_>>().join("\n"),
    );
    (title, body)
}

/// Flux's repo, which every checkout checked with Flux pins its crates at.
pub const FLUX: &str = "https://github.com/flux-rs/flux";

/// The Homebrew formula of the Flux the host has installed, whose rev the
/// verify step of agent-cli's skeleton holds every Flux pin to.
pub const TOOLCHAIN: &str = "sunfmin/tap/flux-toolchain";

/// Where in its keg the toolchain records what it was built from.
pub const TOOLCHAIN_INPUTS: &str = "share/flux-toolchain/inputs.json";

/// The Flux the host has installed: the toolchain's version, and the Flux
/// commit it was built from.
#[derive(Clone, Debug, PartialEq)]
pub struct Toolchain {
    pub version: String,
    pub rev: String,
}

impl Toolchain {
    /// The toolchain of `version` whose [`TOOLCHAIN_INPUTS`] are `inputs`:
    /// none unless its `"flux"` is a full commit, as verify reads it.
    pub fn read(version: &str, inputs: &str) -> Option<Toolchain> {
        let json: serde_json::Value = serde_json::from_str(inputs).ok()?;
        let rev = json.get("flux")?.as_str()?;
        let full = rev.len() == 40 && rev.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
        full.then(|| Toolchain { version: version.into(), rev: rev.into() })
    }
}

/// A bump of Flux: filed, or, with the `number` of the open one to another
/// rev, that one retitled and its body rewritten.
#[derive(Clone, Debug, PartialEq)]
pub struct FluxBump {
    pub number: Option<u64>,
    pub title: String,
    pub body: String,
}

/// What a checkout whose `Cargo.toml` pins `pins` needs, the host's Flux
/// `built`, its open issues `open` (number, title): nothing while every
/// Flux pin is at the toolchain's rev, or while a bump to it is open; else
/// its one bump filed, or the open one, to another rev, retargeted
/// (docs/adr/0054-the-installed-flux-is-followed-at-its-rev.md).
pub fn flux(pins: &[Pin], built: &Toolchain, open: &[(u64, String)]) -> Option<FluxBump> {
    let mut behind: Vec<&str> =
        pins.iter().filter(|p| same_repo(&p.url, FLUX) && p.rev != built.rev).map(|p| p.rev.as_str()).collect();
    behind.sort_unstable();
    behind.dedup();
    if behind.is_empty() {
        return None;
    }
    let title = format!("Bump Flux to {}, the rev flux-toolchain {} is built from", &built.rev[..7], built.version);
    let body = format!(
        "This checkout pins Flux (flux-rs/flux) at {}, and the host's {TOOLCHAIN} {v}, the Flux its verify \
         step checks with, was built from {rev}: until every pin is that rev, verify refuses each landing here.\n\n\
         Pin every flux-rs.git dependency at rev = \"{rev}\" (`agent-cli upgrade` does it in a tool agent-cli new \
         made), run `cargo update --workspace`, and adapt what the new Flux finds.",
        behind.join(", "),
        v = built.version,
        rev = built.rev,
    );
    match open.iter().find(|(_, t)| t.starts_with("Bump Flux to ")) {
        Some((_, t)) if *t == title => None,
        open => Some(FluxBump { number: open.map(|(n, _)| *n), title, body }),
    }
}
