//! A checkout that pins another checkout by git rev: once that one moves
//! past the pin (its latest cut, where it declares a cut; else its base
//! tip), the dependent gets one issue to bump it. What is read here is the
//! dependent's `Cargo.toml`; what is decided is which pins name which repo,
//! what the pin moves to, and the issue's words.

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
pub fn open(dep: &str, open: &[String]) -> bool {
    let titles = titled(dep);
    open.iter().any(|t| titles.iter().any(|p| t.starts_with(p.as_str())))
}

/// The bump issue of `dep`, pinned at `rev`, to `to`, with its landings
/// since the pin (newest first): its title and body.
pub fn issue(dep: &str, rev: &str, to: &Target, landings: &[String]) -> (String, String) {
    let [tip_title, cut_title] = titled(dep);
    let (title, at) = match to {
        Target::Tip(tip) => (format!("{tip_title} ({tip})"), format!("{dep}'s base is at {tip}")),
        Target::Cut(Made { version, commit }) => {
            (format!("{cut_title}{version} ({commit})"), format!("{dep}'s latest cut {version} is at {commit}"))
        }
    };
    let to = to.commit();
    let body = format!(
        "This checkout pins {dep} at {rev}; {at}, {} landing(s) on:\n\n{}\n\n\
         Move the pin to {to}, adapt, and file an issue in {dep} for anything it should fix itself.",
        landings.len(),
        landings.iter().map(|l| format!("- {l}")).collect::<Vec<_>>().join("\n"),
    );
    (title, body)
}
