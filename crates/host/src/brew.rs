//! Homebrew: installing the version a cut made, and finding the binary a
//! formula links. Every call is `brew …`, run through [`crate::Programs`].

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::Host;

/// Seconds to wait before each try of `brew update` and upgrade: a tap
/// pushed seconds ago may not show yet, or another brew holds the
/// formula's lock; and of a run that misses a program another brew
/// installs ([`Brew::past_installs`]). 90s in all.
const TAP_WAITS: [u64; 7] = [0, 2, 4, 8, 16, 30, 30];

/// How long `brew outdated` gets, its update of the taps included.
const OUTDATED_LIMIT: Duration = Duration::from_secs(60);

/// What an install or upgrade runs with: Homebrew keeps the keg before
///, so a version whose proof fails is linked back to it;
/// [`Brew::prune`] removes it once what replaced it is proven.
const KEEP_KEG: [(&str, &str); 1] = [("HOMEBREW_NO_INSTALL_CLEANUP", "1")];

/// Homebrew, reached through the programs the host runs.
pub struct Brew<'a>(pub &'a dyn Host);

/// One install step, after the taps have been updated.
pub enum Action {
    Install,
    Upgrade,
}

impl Brew<'_> {
    fn brew(&self, args: &[&str]) -> Result<String, String> {
        self.0.programs().run("brew", args).result("brew", args)
    }

    /// Homebrew's own prefix, which its links are under.
    fn prefix(&self) -> Result<PathBuf, String> {
        Ok(self.brew(&["--prefix"])?.trim().into())
    }

    /// Where `formula`'s keg of `version` (a tag such as `v0.1.1`) is, if Homebrew has it.
    fn keg_dir(&self, formula: &str, version: &str) -> Result<PathBuf, String> {
        Ok(Path::new(self.brew(&["--cellar", formula])?.trim()).join(bare(version)))
    }

    /// `brew <verb> <formula>`, an install or upgrade, keeping the keg before.
    pub fn install(&self, action: Action, formula: &str) -> Result<String, String> {
        let verb = match action {
            Action::Install => "install",
            Action::Upgrade => "upgrade",
        };
        let args = [verb, formula];
        self.0.programs().run_env("brew", &args, &KEEP_KEG).result("brew", &args)
    }

    // The first cut installs it: `brew upgrade` refuses a formula not installed.
    fn install_newest(&self, formula: &str) -> Result<String, String> {
        self.install(if self.installed(formula) { Action::Upgrade } else { Action::Install }, formula)
    }

    /// Installs or upgrades `formula` to `version` (a tag such as `v0.1.1`);
    /// answers none, or the newer version (a tag such as `v0.1.2`) Homebrew
    /// has in its place (another cut's, installed first: nothing waits for an
    /// older one), or why Homebrew has not that version, or does not link it.
    /// Another brew holding the formula's lock is waited for: once it frees,
    /// the version installed is what counts, whoever installed it.
    pub fn upgrade(&self, formula: &str, version: &str) -> Result<Option<String>, String> {
        self.upgrade_within(&TAP_WAITS, formula, version)
    }

    /// [`Brew::upgrade`] in one try, for a caller that tries again itself.
    pub fn upgrade_once(&self, formula: &str, version: &str) -> Result<Option<String>, String> {
        self.upgrade_within(&TAP_WAITS[..1], formula, version)
    }

    fn upgrade_within(&self, waits: &[u64], formula: &str, version: &str) -> Result<Option<String>, String> {
        let upgrade = || {
            let _ = self.brew(&["update", "--quiet"]);
            self.install_newest(formula)
        };
        // `brew update` may see the tap seconds before its new formula; then
        // the upgrade has nothing to do and succeeds. Wait, backing off, up
        // to a bound before it fails.
        let (mut waited, mut locked) = (0, None);
        for &wait in waits {
            if wait > 0 {
                self.0.clock().wait(wait * 1000);
                waited += wait;
            }
            match upgrade() {
                Err(e) if e.contains("has already locked") => locked = Some(e),
                said => {
                    locked = None;
                    said?;
                }
            }
            if self.has(formula, version) {
                return self.linked(formula, version).map(|()| None);
            }
            if let Some(newer) = newer(&self.listed(formula), version) {
                return Ok(Some(newer));
            }
        }
        match locked {
            Some(e) => Err(format!("{e} (still locked after {waited}s{})", self.holder(formula))),
            None => Err(stale(formula, version, &self.listed(formula), waited)),
        }
    }

    /// Whether Homebrew has `formula` installed.
    pub fn installed(&self, formula: &str) -> bool {
        self.brew(&["list", "--formula", formula]).is_ok()
    }

    /// Updates Homebrew's taps once, then upgrades each formula in `formulae`
    /// to the newest version its tap has (factorium#269), or installs it,
    /// not installed (its keg taken by another brew's cleanup): answers what
    /// brew printed, or why it failed. A tap with nothing newer is no failure.
    pub fn upgrade_newest(&self, formulae: &[&str]) -> Result<String, String> {
        self.brew(&["update", "--quiet"])?;
        let mut said = Vec::with_capacity(formulae.len());
        for formula in formulae {
            said.push(self.install_newest(formula)?);
        }
        Ok(said.join(""))
    }

    /// Whether `brew upgrade` of `formulae` would do nothing: each is
    /// installed and none is outdated. Homebrew updates its taps before it
    /// answers whenever it would before that upgrade, so a version just
    /// published is seen. False when it cannot say, or not in time.
    pub fn newest(&self, formulae: &[&str]) -> bool {
        // It fails when one is outdated; one not installed is not.
        let outdated = [&["outdated", "--quiet"], formulae].concat();
        self.0.programs().run_within("brew", &outdated, OUTDATED_LIMIT).is_some_and(|said| said.ok)
            && formulae.iter().all(|f| self.installed(f))
    }

    /// `formula`'s keg of `version` (a tag such as `v0.1.1`), canonical, if
    /// Homebrew has it: what a cut of that version proves and keeps,
    /// whatever the links name.
    pub fn keg(&self, formula: &str, version: &str) -> Option<PathBuf> {
        self.keg_dir(formula, version).ok()?.canonicalize().ok()
    }

    /// The keg Homebrew links `formula` to (its opt link, canonical) and that keg's version,
    /// if it is installed. The opt link of a tapped formula is named by its name alone. Read under
    /// Homebrew's own prefix: `brew --prefix <formula>` loads the formula, 0.53 s against 0.045 s,
    /// and a tick asks this.
    pub fn linked_keg(&self, formula: &str) -> Option<(PathBuf, String)> {
        let opt = self.prefix().ok()?.join("opt").join(formula.rsplit('/').next()?);
        let keg = opt.canonicalize().ok()?;
        let version = keg.file_name()?.to_str()?.to_string();
        Some((keg, version))
    }

    /// The programs an install, whoever ran it, took off PATH at some time since `since` (ms since
    /// the epoch): Homebrew unlinks a formula's keg before it links the new one. Each whose link in
    /// `<brew --prefix>/bin` was made since then; and, as an install still runs (it holds the
    /// formula's lock), each of the formula's kegs' that has no link now.
    pub fn relinked(&self, since: i64) -> Vec<String> {
        let Ok(prefix) = self.prefix() else { return Vec::new() };
        let bin = prefix.join("bin");
        let made = |link: &Path| {
            let m = std::fs::symlink_metadata(link).ok().filter(std::fs::Metadata::is_symlink)?;
            Some(m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64)
        };
        let mut programs = entries(&bin);
        programs.retain(|p| made(&bin.join(p)).is_some_and(|at| at >= since));
        let locks = prefix.join("var/homebrew/locks");
        for lock in entries(&locks) {
            let Some(formula) = lock.strip_suffix(".formula.lock").filter(|_| crate::held(&locks.join(&lock))) else {
                continue;
            };
            let cellar = prefix.join("Cellar").join(formula);
            let kegs = entries(&cellar).into_iter().flat_map(|keg| entries(&cellar.join(keg).join("bin")));
            programs.extend(kegs.filter(|p| made(&bin.join(p)).is_none()));
        }
        programs
    }

    /// Why the failure of what ran since `since` and said `said` is an install's: it says a
    /// program is missing that Homebrew linked anew since then, or is installing now
    /// ([`Brew::relinked`]). What ran is to be tried again, not judged.
    pub fn installed_over(&self, since: i64, said: &str) -> Option<String> {
        let program = self.relinked(since).into_iter().find(|p| missing(said, p))?;
        Some(format!(
            "found `{program}` missing as Homebrew installed it (it unlinks the keg before it links the new one)"
        ))
    }

    /// What `run` answers, run again while its `fault` is an install's ([`Brew::installed_over`]),
    /// after each of [`TAP_WAITS`]; the last answer stands, whatever it is. Blocks: never in a tick.
    pub fn past_installs<T>(&self, run: impl Fn() -> T, fault: impl Fn(&T) -> Option<String>) -> T {
        let clock = self.0.clock();
        for wait in &TAP_WAITS[1..] {
            let since = clock.now();
            let answer = run();
            if fault(&answer).and_then(|said| self.installed_over(since, &said)).is_none() {
                return answer;
            }
            clock.wait(wait * 1000);
        }
        run()
    }

    /// Links `keg` (canonical, `<cellar>/<formula>/<version>`) back in
    /// place of the version Homebrew links, as `brew link` would: the opt
    /// link, PATH's link to each of its programs, and Homebrew's record of
    /// the linked keg, each moved in one rename. Answers
    /// why, naming the link, when one is not moved.
    pub fn link_back(&self, keg: &Path) -> Result<(), String> {
        let name = keg.parent().and_then(Path::file_name).ok_or_else(|| format!("{} is no keg", keg.display()))?;
        let prefix = self.prefix()?;
        // Relative, as Homebrew links: `up` levels from the link's dir to the prefix.
        let rel = keg.strip_prefix(prefix.canonicalize().unwrap_or_default()).unwrap_or(keg).to_path_buf();
        let to = |up: usize, rest: &Path| (0..up).fold(PathBuf::new(), |p, _| p.join("..")).join(&rel).join(rest);
        let mut links = vec![(prefix.join("opt").join(name), to(1, Path::new("")))];
        let programs = std::fs::read_dir(keg.join("bin")).map_err(|e| format!("{}: {e}", keg.join("bin").display()))?;
        for p in programs.flatten() {
            links.push((prefix.join("bin").join(p.file_name()), to(1, &Path::new("bin").join(p.file_name()))));
        }
        let linked = prefix.join("var/homebrew/linked");
        if linked.is_dir() {
            links.push((linked.join(name), to(3, Path::new(""))));
        }
        for (link, to) in links {
            let part = link.with_extension("factorium-part");
            let _ = std::fs::remove_file(&part);
            let moved = std::os::unix::fs::symlink(&to, &part).and_then(|()| std::fs::rename(&part, &link));
            moved.map_err(|e| format!("linking `{}` to `{}`: {e}", link.display(), to.display()))?;
        }
        Ok(())
    }

    /// Removes each keg of `keg`'s formula of a version before `keg`'s
    /// (canonical, `<cellar>/<formula>/<version>`), once the opt link names
    /// it: what an install kept to link back to, no longer needed. A newer
    /// one, refused and linked back from, stays; nothing goes while the opt
    /// link names another.
    pub fn prune(&self, keg: &Path) -> Result<(), String> {
        let Some(kegs) = keg.parent() else { return Ok(()) };
        let name = kegs.file_name().unwrap_or_default();
        let prefix = self.prefix()?;
        if prefix.join("opt").join(name).canonicalize().ok().as_deref() != Some(keg) {
            return Ok(());
        }
        let mine = numbers(&keg.file_name().unwrap_or_default().to_string_lossy());
        for other in std::fs::read_dir(kegs).map_err(|e| format!("{}: {e}", kegs.display()))?.flatten() {
            let path = other.path();
            if path.is_dir() && numbers(&other.file_name().to_string_lossy()) < mine {
                std::fs::remove_dir_all(&path).map_err(|e| format!("removing {}: {e}", path.display()))?;
            }
        }
        Ok(())
    }

    /// Whether Homebrew has `version` (a tag such as `v0.1.1`) of `formula`
    /// installed, whoever installed it.
    pub fn has(&self, formula: &str, version: &str) -> bool {
        names(&self.listed(formula), version)
    }

    /// Whether every program in `formula`'s keg of `version` is what PATH
    /// finds: `<brew --prefix>/bin/<name>` resolves into that keg. A keg in
    /// the cellar whose link is missing or stale (factorium#244) is linked
    /// once with `brew link --overwrite`; answers why, naming each link and
    /// where it points, when that leaves one still outside the keg.
    pub fn linked(&self, formula: &str, version: &str) -> Result<(), String> {
        if self.unlinked(formula, version)?.is_empty() {
            return Ok(());
        }
        let said = self.brew(&["link", "--overwrite", formula]).err().map(|e| format!(" ({e})")).unwrap_or_default();
        let left = self.unlinked(formula, version)?;
        if left.is_empty() {
            return Ok(());
        }
        Err(format!(
            "Homebrew has {formula} {} in its cellar, but {} after `brew link --overwrite {formula}`{said}",
            bare(version),
            left.join("; ")
        ))
    }

    /// Each program in `formula`'s keg of `version` whose PATH link does not
    /// resolve into that keg, as `` `<link>` points to `<target>` ``.
    fn unlinked(&self, formula: &str, version: &str) -> Result<Vec<String>, String> {
        let keg = self.keg_dir(formula, version)?;
        let mut names = entries(&keg.join("bin"));
        if names.is_empty() {
            return Ok(Vec::new());
        }
        names.sort();
        let bin = self.prefix()?.join("bin");
        let keg = keg.canonicalize().unwrap_or(keg);
        let stale = |name| {
            let link = bin.join(name);
            let into = link.canonicalize().is_ok_and(|to| to.starts_with(&keg));
            let to = match std::fs::read_link(&link) {
                Ok(to) => format!("points to `{}`", to.display()),
                Err(_) if link.exists() => "is not a link".to_string(),
                Err(_) => "is missing".to_string(),
            };
            (!into).then(|| format!("`{}` {to}", link.display()))
        };
        Ok(names.into_iter().filter_map(stale).collect())
    }

    fn listed(&self, formula: &str) -> String {
        self.brew(&["list", "--versions", formula]).unwrap_or_default()
    }

    /// `; held by <pid command>` for each brew process `ps` finds on
    /// `formula`: nothing when it finds none.
    fn holder(&self, formula: &str) -> String {
        let name = formula.rsplit('/').next().unwrap_or(formula);
        self.0
            .processes()
            .into_iter()
            .filter(|p| {
                p.command.contains("brew") && p.command.split_whitespace().any(|w| w.rsplit('/').next() == Some(name))
            })
            .map(|p| format!("; held by {} {}", p.pid, p.command))
            .collect()
    }

    /// Where Homebrew links the program `me` (a path canonical, as
    /// `<cellar>/<formula>/<version>/bin/<name>`), if Homebrew installed
    /// it: the opt link, which follows whichever version is installed, `me`'s
    /// or a newer one.
    pub fn link_of(&self, me: &Path) -> Option<PathBuf> {
        let kegs = me.parent()?.parent()?.parent()?;
        let prefix = self.brew(&["--prefix", kegs.file_name()?.to_str()?]).ok()?;
        let bin = Path::new(prefix.trim()).join("bin").join(me.file_name()?);
        (bin.canonicalize().ok()?.parent()?.parent()?.parent()? == kegs).then_some(bin)
    }
}

/// The names in the directory `dir`: none where it cannot be read.
fn entries(dir: &Path) -> Vec<String> {
    let read = std::fs::read_dir(dir).into_iter().flatten().flatten();
    read.map(|e| e.file_name().to_string_lossy().into_owned()).collect()
}

/// Whether a line of `said` says `program` is not there: `not found` or `No such file or
/// directory`, naming it as a word.
fn missing(said: &str, program: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || "._-+".contains(c);
    said.lines().any(|l| {
        (l.contains("not found") || l.contains("No such file or directory"))
            && l.split(|c| !word(c)).any(|w| w == program)
    })
}

/// A version's tag as Homebrew names the version: its leading v aside.
fn bare(version: &str) -> &str {
    version.strip_prefix('v').unwrap_or(version)
}

/// A keg's version as its numbers in order, to compare: `0.1.80_1` is `[0, 1, 80, 1]`.
fn numbers(version: &str) -> Vec<u64> {
    version.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect()
}

/// Whether `brew list --versions` output names `version` (its leading v aside).
fn names(listed: &str, version: &str) -> bool {
    listed.split_whitespace().skip(1).any(|v| v == bare(version))
}

/// The newest version `brew list --versions` output names past `version` (its leading v
/// aside), as a tag.
fn newer(listed: &str, version: &str) -> Option<String> {
    let mine = numbers(version);
    let newest = listed.split_whitespace().skip(1).max_by_key(|v| numbers(v))?;
    (numbers(newest) > mine).then(|| format!("v{newest}"))
}

/// Why a cut's install failed: Homebrew still has another version.
fn stale(formula: &str, version: &str, listed: &str, waited: u64) -> String {
    let listed = listed.trim();
    let has = if listed.is_empty() { "nothing".to_string() } else { format!("`{listed}`") };
    format!("Homebrew has {has} of {formula}, not {}, after brew update and upgrade for {waited}s", bare(version))
}
