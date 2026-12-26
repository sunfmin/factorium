//! Homebrew's tap, cellar and links in the scenario's directory.

use factorium_host::fork::Alone as _;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use factorium::host::{Clock, Said};

use super::{During, FakeHost, StandIn, git_of};

/// Homebrew as `brew` answers. Its tap holds, once `brew update` sees it,
/// the newest tag of the remote of the formula's name.
#[derive(Default)]
pub struct FakeBrew {
    /// Before the next upgrade.
    pub during: During,
    /// Before the next `brew list`.
    pub during_list: During,
    /// Formula → the version installed.
    pub installed: BTreeMap<String, String>,
    /// Formula → the version the tap has.
    pub tap: BTreeMap<String, String>,
    /// How many more `brew update`s see the tap as it was.
    pub behind: u32,
    /// Install and upgrade succeed and change nothing (Homebrew does not link).
    pub stuck: bool,
    /// How many more installs and upgrades find the formula locked by another brew.
    pub locked: u32,
    /// The other brew installs the tap's version while it holds the lock.
    pub holder_installs: bool,
    /// What installs and upgrades fail with, if they fail as no lock does.
    pub refuses: Option<String>,
    /// Install and upgrade leave PATH's `bin/<name>` on the keg before, and
    /// remove that keg.
    pub stale_link: bool,
    /// `brew link --overwrite` leaves the links as they are.
    pub relink_fails: bool,
    /// Formula → the `bin` dir an install with no keg before copies, as one from the tap's archive.
    pub fresh: BTreeMap<String, PathBuf>,
}

/// The failures the stand-in Homebrew answers when asked (truefit.toml's
/// brew `faults`, named by `TRUEFIT_FAULT` to `standin fake`):
/// `upgrade-refused`, every install and upgrade refused, though `brew
/// update` took effect, as brew refuses one whose download fails.
pub const BREW_FAULTS: [&str; 1] = ["upgrade-refused"];

impl FakeBrew {
    /// Sets, or clears, the failure `name` (one of [`BREW_FAULTS`]).
    pub fn fault(&mut self, name: &str, on: bool) {
        match name {
            "upgrade-refused" => {
                self.refuses = on.then(|| "Error: Failure while executing; `curl` exited with 6".to_string())
            }
            _ => panic!("no Homebrew fault {name}: {BREW_FAULTS:?}"),
        }
    }

    fn answer(&mut self, root: &Path, args: &[&str], keeps_keg: bool, at: i64) -> Said {
        let text =
            |ok: bool, out: String| Said { ok, out, err: if ok { String::new() } else { "Error: No such keg".into() } };
        let formula = args.last().copied().unwrap_or_default().to_string();
        match args {
            ["update", ..] if self.behind > 0 => {
                self.behind -= 1;
                text(true, String::new())
            }
            ["update", ..] => {
                for remote in std::fs::read_dir(root.join("remotes")).into_iter().flatten().flatten() {
                    let name = remote.file_name().to_string_lossy().trim_end_matches(".git").to_string();
                    let tags = git_of(root, &remote.path(), &["tag", "--sort=-v:refname"]).unwrap_or_default();
                    if let Some(tag) = tags.lines().next() {
                        self.tap.insert(name, tag.trim_start_matches('v').to_string());
                    }
                }
                text(true, String::new())
            }
            ["list", "--formula", _] => text(self.installed.contains_key(&formula), formula.clone()),
            ["list", "--versions", _] => match self.installed.get(&formula) {
                Some(v) => text(true, format!("{formula} {v}\n")),
                None => text(false, String::new()),
            },
            // Fails naming each outdated; one no tap has, it cannot answer; one not installed is not outdated.
            ["outdated", "--quiet", named @ ..] => {
                // A keg alone cannot establish that the tap has no newer version.
                let known = |f: &&str| self.tap.contains_key(*f);
                let newer = |f: &&&str| {
                    self.installed.get(**f).is_some_and(|v| self.tap.get(**f).is_some_and(|tapped| tapped != v))
                };
                let outdated: String = named.iter().filter(newer).map(|f| format!("{f}\n")).collect();
                text(outdated.is_empty() && named.iter().all(known), outdated)
            }
            ["upgrade", _] if !self.installed.contains_key(&formula) => text(false, String::new()),
            ["install" | "upgrade", _] if self.refuses.is_some() => {
                Said { ok: false, out: String::new(), err: self.refuses.clone().unwrap() }
            }
            ["install" | "upgrade", _] if self.locked > 0 => {
                self.locked -= 1;
                if let Some(v) = self.tap.get(&formula).filter(|_| self.holder_installs).cloned() {
                    self.installed.insert(formula.clone(), v.clone());
                    link(root, &formula, &v, Keg::Cleaned, self.fresh.get(&formula), at);
                }
                let cellar = root.join("brew/Cellar").join(&formula);
                let err = format!(
                    "Error: A `brew upgrade {formula}` process has already locked {}.\nPlease wait for it to finish or terminate it to continue.",
                    cellar.display()
                );
                Said { ok: false, out: String::new(), err }
            }
            // No tap has it, as `brew update` last saw them.
            ["install", _] if !self.tap.contains_key(&formula) && !self.installed.contains_key(&formula) => {
                text(false, String::new())
            }
            ["install" | "upgrade", _] => {
                if let Some(v) = self.tap.get(&formula).filter(|_| !self.stuck) {
                    self.installed.insert(formula.clone(), v.clone());
                    let before = match (self.stale_link, keeps_keg) {
                        (true, _) => Keg::Stale,
                        (false, true) => Keg::Kept,
                        (false, false) => Keg::Cleaned,
                    };
                    link(root, &formula, v, before, self.fresh.get(&formula), at);
                }
                text(true, format!("==> {} {formula}\n", args[0]))
            }
            // A tapped formula, `tap/name`, is linked by its name alone, as Homebrew links it.
            ["--prefix", _] => {
                let name = formula.rsplit('/').next().unwrap_or_default();
                text(true, format!("{}\n", root.join("brew/opt").join(name).display()))
            }
            ["--prefix"] => text(true, format!("{}\n", root.join("brew").display())),
            ["--cellar", _] => text(true, format!("{}\n", root.join("brew/Cellar").join(&formula).display())),
            ["link", "--overwrite", _] => {
                if !self.relink_fails {
                    link_bin(root, &formula, at);
                }
                text(true, String::new())
            }
            _ => text(false, String::new()),
        }
    }
}

/// What an install leaves of the keg before.
#[derive(Clone, Copy, PartialEq)]
enum Keg {
    /// Removed, as Homebrew's install cleanup does.
    Cleaned,
    /// Kept, as with `HOMEBREW_NO_INSTALL_CLEANUP`.
    Kept,
    /// Removed, PATH's links left on it.
    Stale,
}

/// Homebrew's layout, where a scenario made one for `formula`: version `v`
/// in the cellar, its binaries copied from the version before (or from `fresh`, with none
/// before), the opt link moved to it, and PATH's links to its binaries; the keg before as
/// `before` says.
fn link(root: &Path, formula: &str, v: &str, before: Keg, fresh: Option<&PathBuf>, at: i64) {
    let cellar = root.join("brew/Cellar").join(formula);
    let opt = root.join("brew/opt").join(formula);
    let was = opt.canonicalize().ok();
    let Some(bin) = was.as_ref().map(|w| w.join("bin")).or(fresh.cloned()) else { return };
    std::fs::create_dir_all(cellar.join(v)).unwrap();
    Command::new("cp").args(["-R", &bin.to_string_lossy(), &cellar.join(v).to_string_lossy()]).status_alone().unwrap();
    let _ = std::fs::remove_file(&opt);
    std::fs::create_dir_all(opt.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(cellar.join(v), &opt).unwrap();
    if before != Keg::Stale {
        link_bin(root, formula, at);
    }
    if let Some(was) = was.filter(|w| before != Keg::Kept && *w != cellar.join(v).canonicalize().unwrap()) {
        std::fs::remove_dir_all(was).unwrap();
    }
}

/// Links PATH's `bin/<name>` to each binary of the keg `formula`'s opt link
/// follows, relative as Homebrew links them, over what was there, each made `at` (the scenario's clock).
pub fn link_bin(root: &Path, formula: &str, at: i64) {
    let Ok(keg) = root.join("brew/opt").join(formula).canonicalize() else { return };
    let bin = root.join("brew/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let cellar = root.join("brew/Cellar").canonicalize().unwrap();
    let kept = keg.strip_prefix(&cellar).unwrap();
    for program in std::fs::read_dir(keg.join("bin")).into_iter().flatten().flatten() {
        let link = bin.join(program.file_name());
        let _ = std::fs::remove_file(&link);
        let to = Path::new("../Cellar").join(kept).join("bin").join(program.file_name());
        std::os::unix::fs::symlink(to, &link).unwrap();
        made_at(&link, at);
    }
}

/// `formula`'s keg, holding its one program, that no link in PATH's `bin` names: as Homebrew leaves
/// it between unlinking the keg before and linking the new one.
pub fn unlinked(root: &Path, formula: &str) {
    let (keg, opt) = (root.join("brew/Cellar").join(formula).join("0.1.0"), root.join("brew/opt").join(formula));
    std::fs::create_dir_all(keg.join("bin")).unwrap();
    std::fs::write(keg.join("bin").join(formula), "").unwrap();
    std::fs::create_dir_all(opt.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&keg, &opt).unwrap();
}

/// `formula`'s lock, held as another brew that installs it holds it, until it is unlocked or dropped.
pub fn installing(root: &Path, formula: &str) -> std::fs::File {
    let locks = root.join("brew/var/homebrew/locks");
    std::fs::create_dir_all(&locks).unwrap();
    let lock = std::fs::File::create(locks.join(format!("{formula}.formula.lock"))).unwrap();
    lock.lock().unwrap();
    lock
}

/// Dates the link at `link` itself, not what it names, `at` (ms since the epoch).
fn made_at(link: &Path, at: i64) {
    let at = format!("{}.{:03}Z", factorium_domain::when::utc(at).trim_end_matches('Z'), at % 1000);
    let dated = Command::new("touch").args(["-h", "-d", &at]).arg(link).status_alone().unwrap();
    assert!(dated.success(), "dating {} {at}", link.display());
}

impl FakeHost {
    /// The `brew` commands run, oldest first.
    pub fn brewed(&self) -> Vec<String> {
        self.ran.lock().unwrap().iter().filter_map(|r| r.strip_prefix("brew ")).map(str::to_string).collect()
    }
}

impl StandIn for Mutex<FakeBrew> {
    fn set_fault(&self, name: &str, on: bool) {
        self.lock().unwrap().fault(name, on);
    }

    fn run(&self, host: &FakeHost, args: &[&str], env: &[(&str, &str)]) -> Said {
        if args.first() == Some(&"upgrade") {
            let hook = self.lock().unwrap().during.take();
            if let Some(run) = hook {
                run();
            }
        }
        if args.first() == Some(&"list") {
            let hook = self.lock().unwrap().during_list.take();
            if let Some(run) = hook {
                run();
            }
        }
        let keeps_keg = env.contains(&("HOMEBREW_NO_INSTALL_CLEANUP", "1"));
        self.lock().unwrap().answer(&host.root, args, keeps_keg, host.clock.now())
    }
}
