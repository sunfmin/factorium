//! git, as a program: every call runs `git` in a directory as the host runs
//! it (or answers as it would, where that is certain: `refs`) — with the host's home, so with the config that home holds and no
//! other — and answers what it printed, or why it failed. The app makes one
//! through [`crate::Host`]; a checkout's repo is one value, and what the app
//! does to it (fetch a tip, a work dir detached, a push that requires what it
//! read, a file at a rev, a tag) is a method here, not git arguments there.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

use factorium_domain::mutants;

use crate::Clock;
use crate::fork::Alone;

/// Origin's version tags, as [`Git::fetch_all`] fetches them into [`ORIGIN_TAGS`]: there, and
/// not over this repo's own tags, so a fetch never drops a tag a cut has made and not yet pushed.
const VERSION_TAGS: &str = "refs/tags/v*";
const ORIGIN_TAGS: &str = "refs/remotes/origin/tags/";
/// The file in a repo's git dir that [`Git::tracking_lock`] locks.
const TRACKING_LOCK: &str = "factorium-fetch.lock";

/// The git program, found once: the binary in the exec path of the `git` on
/// PATH. On macOS `/usr/bin/git` is a shim that looks Xcode's git up on every
/// call, which more than doubled a call's time (6.7ms against 15.2ms,
/// factorium#98); the exec path holds the binary it runs. `git` when there is
/// none.
fn binary() -> &'static Path {
    static BINARY: OnceLock<PathBuf> = OnceLock::new();
    BINARY.get_or_init(|| {
        let out = Command::new("git").arg("--exec-path").stdin(Stdio::null()).output_alone();
        let dir =
            out.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
        dir.map(|d| Path::new(&d).join("git")).filter(|p| p.is_file()).unwrap_or_else(|| PathBuf::from("git"))
    })
}

/// Why a branch does not merge: git's own words, where git refused or
/// failed, and every conflicting file. Said as one line by its `Display`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoMerge {
    pub git: Option<String>,
    pub files: Vec<String>,
}

impl NoMerge {
    fn git(e: String) -> NoMerge {
        NoMerge { git: Some(e), files: Vec::new() }
    }
}

impl std::fmt::Display for NoMerge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let files = (!self.files.is_empty()).then(|| format!("conflicts in: {}", self.files.join(", ")));
        match (&self.git, files) {
            (Some(e), Some(files)) => write!(f, "{e}; {files}"),
            (Some(e), None) => f.write_str(e),
            (None, files) => f.write_str(&files.unwrap_or_default()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Git {
    pub dir: PathBuf,
    home: PathBuf,
    /// What dates the commits, merges and tags it makes; git's own clock if none.
    clock: Option<Arc<dyn Clock>>,
    /// The time, Unix seconds, it dates them at instead, whatever the clock reads.
    at: Option<i64>,
}

impl Git {
    /// git in `dir` as the host whose home is `home` runs it.
    pub fn new(home: impl Into<PathBuf>, dir: impl Into<PathBuf>) -> Git {
        Git { dir: dir.into(), home: home.into(), clock: None, at: None }
    }

    /// The same git, dating what it commits by `clock`.
    pub fn dated(self, clock: Arc<dyn Clock>) -> Git {
        Git { clock: Some(clock), ..self }
    }

    /// The same git, dating what it commits at `secs`, Unix seconds: what it makes again of the
    /// same commits is then the same commit.
    pub fn dated_at(self, secs: i64) -> Git {
        Git { at: Some(secs), ..self }
    }

    /// git in `dir`, as the same host.
    pub fn at(&self, dir: impl Into<PathBuf>) -> Git {
        Git { dir: dir.into(), ..self.clone() }
    }

    /// Runs git; its output trimmed, or its error.
    pub fn run(&self, args: &[&str]) -> Result<String, String> {
        self.run_with(args, &[])
    }

    fn run_extra(&self, head: &[&str], tail: &[String]) -> Result<String, String> {
        let mut args = head.to_vec();
        args.extend(tail.iter().map(String::as_str));
        self.run(&args)
    }

    fn lines(&self, args: &[&str]) -> Result<Vec<String>, String> {
        Ok(self.run(args)?.lines().map(str::to_string).collect())
    }

    fn resolve(&self, rev: &str) -> Option<String> {
        object_id(rev).or_else(|| read_ref(&self.dir, rev))
    }

    /// [`Git::run`], with `env` added to git's environment.
    fn run_with(&self, args: &[&str], env: &[(&str, &Path)]) -> Result<String, String> {
        self.run_coded(args, env, None).map(|(_, said)| said)
    }

    /// [`Git::run`], with `input` fed to git's stdin.
    fn run_stdin(&self, args: &[&str], input: &[u8]) -> Result<String, String> {
        self.run_io(args, &[], Some(input), None).map(|(_, said)| said)
    }

    /// [`Git::run_with`], exiting `also` answered as well, with its exit code.
    fn run_coded(&self, args: &[&str], env: &[(&str, &Path)], also: Option<i32>) -> Result<(i32, String), String> {
        self.run_io(args, env, None, also)
    }

    fn run_io(
        &self,
        args: &[&str],
        env: &[(&str, &Path)],
        input: Option<&[u8]>,
        also: Option<i32>,
    ) -> Result<(i32, String), String> {
        let out = self.output(args, env, input)?;
        let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let code = out.status.code();
        if out.status.success() || (also.is_some() && code == also) {
            Ok((code.unwrap_or(0), said))
        } else {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(format!("git {}: {}", args.join(" "), if err.is_empty() { said } else { err }))
        }
    }

    /// What git printed, `input` fed to it (none: an empty stdin).
    fn output(&self, args: &[&str], env: &[(&str, &Path)], input: Option<&[u8]>) -> Result<Output, String> {
        // What factorium itself commits (a landing merge, a cut tag, the
        // watch's home) needs an identity; a host with none commits as factorium.
        let commits = matches!(args.first(), Some(&("commit" | "commit-tree" | "merge" | "tag")));
        let as_factorium = commits && !self.holds(&["config", "user.email"]);
        let secs = self.at.or_else(|| self.clock.as_ref().map(|c| c.now().div_euclid(1000)));
        let date = secs.filter(|_| commits).map(|s| format!("@{s} +0000"));
        let output = |program: &Path| {
            let mut git = Command::new(program);
            // The host's own config is what its home holds.
            git.env("HOME", &self.home).env_remove("XDG_CONFIG_HOME").env_remove("GIT_CONFIG_GLOBAL");
            git.envs(env.iter().copied());
            if let Some(d) = &date {
                git.env("GIT_AUTHOR_DATE", d).env("GIT_COMMITTER_DATE", d);
            }
            if as_factorium {
                for v in ["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"] {
                    git.env(v, "factorium");
                }
                for v in ["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"] {
                    git.env(v, "factorium@localhost");
                }
            }
            git.args(args).current_dir(&self.dir).env("GIT_TERMINAL_PROMPT", "0");
            let Some(input) = input else { return git.stdin(Stdio::null()).output_alone() };
            let mut child = git.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn_alone()?;
            let mut stdin = child.stdin.take().expect("piped");
            // Fed beside the read, so a full stdout never stalls the feed.
            std::thread::scope(|s| {
                let fed = s.spawn(move || std::io::Write::write_all(&mut stdin, input));
                let out = child.wait_with_output();
                fed.join().expect("a write does not panic").and(out)
            })
        };
        // A binary found once may be gone since (git upgraded): `git` on PATH then.
        match output(binary()) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => output(Path::new("git")),
            out => out,
        }
        .map_err(|e| format!("git {}: {e}", args.join(" ")))
    }

    /// Whether git answers yes (exit 0).
    pub fn holds(&self, args: &[&str]) -> bool {
        self.run(args).is_ok()
    }

    /// Makes `dir` a repo of one empty commit, unless it is one.
    pub fn init(&self, message: &str) -> Result<(), String> {
        if self.dir.join(".git").exists() {
            return Ok(());
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        self.run(&["init", "--quiet"])?;
        self.run(&["commit", "--quiet", "--allow-empty", "-m", message]).map(|_| ())
    }

    /// The commit `rev` names.
    pub fn sha(&self, rev: &str) -> Result<String, String> {
        if let Some(id) = read_ref(&self.dir, rev) {
            return Ok(id);
        }
        self.run(&["rev-parse", "--verify", "--quiet", &format!("{rev}^{{commit}}")])
    }

    /// The tree of `rev`.
    pub fn tree(&self, rev: &str) -> Result<String, String> {
        self.run(&["rev-parse", &format!("{rev}^{{tree}}")])
    }

    /// The text of `file` at `rev`, if it has one.
    pub fn shown(&self, rev: &str, file: &str) -> Option<String> {
        let Some(id) = self.resolve(rev) else {
            return self.run(&["show", &format!("{rev}:{file}")]).ok();
        };
        let at = format!("{id}:{file}");
        // A commit that lacks the file lacks it for good.
        let lacks = |e: &str| e.contains("does not exist in") || e.contains("exists on disk, but not in");
        once(&self.dir, &format!("show {at}"), lacks, || self.run(&["show", &at])).ok()
    }

    /// Every file the tree of `rev` holds, by its path.
    pub fn files(&self, rev: &str) -> Result<BTreeSet<String>, String> {
        let listed = self.run(&["ls-tree", "-r", "-z", "--name-only", rev])?;
        Ok(listed.split('\0').filter(|n| !n.is_empty()).map(str::to_owned).collect())
    }

    /// The texts of `files` at `rev`, all read by one git (`cat-file
    /// --batch`, one name a line: none may hold a newline); a file it cannot
    /// read is left out.
    pub fn texts(&self, rev: &str, files: &[String]) -> BTreeMap<String, String> {
        let input: String = files.iter().map(|f| format!("{rev}:{f}\n")).collect();
        let out =
            self.output(&["cat-file", "--batch"], &[], Some(input.as_bytes())).map(|o| o.stdout).unwrap_or_default();
        let (mut texts, mut rest) = (BTreeMap::new(), out.as_slice());
        // Each answer: `<id> <type> <size>\n<size bytes>\n`, or `<name> missing\n`.
        for file in files {
            let Some(end) = rest.iter().position(|&b| b == b'\n') else { break };
            let head = String::from_utf8_lossy(&rest[..end]).into_owned();
            rest = &rest[end + 1..];
            let mut fields = head.rsplitn(3, ' ');
            let (size, kind) = (fields.next(), fields.next());
            let Some(size) = size.and_then(|n| n.parse::<usize>().ok()).filter(|n| rest.len() > *n) else { continue };
            if kind == Some("blob") {
                texts.insert(file.clone(), String::from_utf8_lossy(&rest[..size]).into_owned());
            }
            rest = &rest[size + 1..];
        }
        texts
    }

    /// Absence is a valid default only when git can read the tree and
    /// confirm the file is missing. Both reads name the same commit.
    pub fn file_at(&self, rev: &str, file: &str) -> Result<Option<String>, String> {
        let id = object_id(rev).map_or_else(|| self.sha(rev), Ok)?;
        if let Some(text) = self.shown(&id, file) {
            return Ok(Some(text));
        }
        let files = once(
            &self.dir,
            &format!("ls-tree {id} {file}"),
            |_| false,
            || self.run(&["ls-tree", "--name-only", &id, "--", file]),
        )?;
        if files.is_empty() { Ok(None) } else { Err(format!("cannot read {file} at {id}")) }
    }

    /// Fetches `branch` from origin, and origin's tags with it; answers its
    /// tip there. The tags come along so that what gates in a clone of this
    /// repo sees the refs a worker's worktree sees (factorium#109). A tag
    /// here that origin moved is left as it is: the branch is still fetched.
    pub fn fetch(&self, branch: &str) -> Result<String, String> {
        self.fetch_all(&[branch]).map(|mut tips| tips.remove(0))
    }

    /// [`Git::fetch`] of each of `branches` at once, in one fetch; answers
    /// their tips, in order. Refused, nothing fetched, if origin lacks one.
    /// Origin's version tags come with them, as origin has them, beside this
    /// repo's own ([`Git::version_tags`] makes these origin's).
    /// Waits for its turn ([`Git::tracking_lock`]).
    pub fn fetch_all(&self, branches: &[&str]) -> Result<Vec<String>, String> {
        let _one = self.tracking_lock()?;
        let refspecs: Vec<String> = (branches.iter().map(|b| format!("+refs/heads/{b}:refs/remotes/origin/{b}")))
            .chain([format!("+{VERSION_TAGS}:{ORIGIN_TAGS}v*")])
            .collect();
        // A tag of another kind that origin moved refuses `--tags`; the version tags are forced.
        let fetch = |tags: &[&str]| {
            let args = ["fetch", "--quiet", "--prune"].iter().chain(tags).copied().chain(["origin"]);
            self.run(&args.chain(refspecs.iter().map(String::as_str)).collect::<Vec<_>>())
        };
        if let Err(e) = fetch(&["--tags"]) {
            // Origin has no such branch: fetching it without the tags finds none either.
            if e.contains("couldn't find remote ref") {
                return Err(e);
            }
            fetch(&[])?;
        }
        branches.iter().map(|b| self.sha(&format!("refs/remotes/origin/{b}"))).collect()
    }

    /// This repo's turn to move its remote-tracking refs, held until the answer drops: one fetch
    /// or push of a branch at a time, in any process and any of its worktrees, since git refuses a
    /// fetch whose ref another is moving ("cannot lock ref": a tick failed so). A push so waits
    /// out a slow fetch, and a fetch a slow push: the line runs both beside the ticks.
    fn tracking_lock(&self) -> Result<std::fs::File, String> {
        let dot = self.dir.join(".git");
        let common = if dot.is_dir() { dot } else { self.dir.join(self.run(&["rev-parse", "--git-common-dir"])?) };
        let path = common.join(TRACKING_LOCK);
        let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path);
        let file = file.map_err(|e| format!("{}: {e}", path.display()))?;
        file.lock().map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(file)
    }

    /// The files under `dir` the commits of `from..to` added, oldest first, each as `(commit, path)`.
    pub fn added(&self, from: &str, to: &str, dir: &str) -> Result<Vec<(String, String)>, String> {
        let range = format!("{from}..{to}");
        let said =
            self.run(&["log", "--reverse", "--diff-filter=A", "--format=%x00%H", "--name-only", &range, "--", dir])?;
        Ok(said
            .split('\0')
            .filter_map(|c| c.split_once('\n'))
            .flat_map(|(c, fs)| fs.lines().filter(|f| !f.is_empty()).map(move |f| (c.into(), f.into())))
            .collect())
    }

    /// Whether slimfit's record of mutants `file`, as `at` holds it, was made of the range
    /// `from..to`: of a tree that holds a landing of it. One made of the range before holds none,
    /// even made on its worker's own commits, which land in this one. A record that does not say
    /// what it was made of, or names a commit not here, is taken for the range's.
    pub fn recorded_of(&self, (from, to): (&str, &str), at: &str, file: &str) -> bool {
        let Some(made) = self.shown(at, file).as_deref().and_then(mutants::made_at) else { return true };
        if !self.holds(&["cat-file", "-e", &format!("{made}^{{commit}}")]) {
            return true;
        }
        // Each landing holds those before it: the oldest is in a tree that holds any.
        let landings = self.run(&["rev-list", "--first-parent", &format!("{from}..{to}")]).unwrap_or_default();
        landings.lines().last().is_none_or(|oldest| self.is_ancestor(oldest, &made))
    }

    /// Whether `a` is an ancestor of `b`.
    pub fn is_ancestor(&self, a: &str, b: &str) -> bool {
        self.holds(&["merge-base", "--is-ancestor", a, b])
    }

    /// Pushes `sha` to origin's `branch`, but only while `branch` there is
    /// still `expected` (`None`: absent). The push requires what it read.
    /// git moves this repo's `origin/<branch>` with it, so it waits for its turn
    /// ([`Git::tracking_lock`]).
    pub fn push_requiring(&self, sha: &str, branch: &str, expected: Option<&str>) -> Result<(), String> {
        let _one = self.tracking_lock()?;
        let lease = format!("--force-with-lease=refs/heads/{branch}:{}", expected.unwrap_or(""));
        self.run(&["push", "--quiet", &lease, "origin", &format!("{sha}:refs/heads/{branch}")]).map(|_| ())
    }

    /// This worktree, detached on `rev` as git checks it out, nothing else
    /// in it: the branch it was made on (the backend makes each on one) deleted.
    /// A worktree of the checkout sees its tags and remote-tracking refs
    /// as the checkout has them, so a gate here measures against the base
    /// the checkout has. A file whose content `rev` does not change is left be, whatever its times:
    /// a forced checkout writes anew each whose times are not the index's, so that is refreshed first.
    pub fn detached(&self, rev: &str) -> Result<(), String> {
        let branch = self.branch();
        // It fails where a file did change: the checkout puts that one back.
        let _ = self.run(&["update-index", "-q", "--refresh"]);
        self.run(&["checkout", "--quiet", "--detach", "--force", rev])?;
        self.run(&["clean", "-fdq"])?;
        branch.map_or(Ok(()), |b| self.run(&["branch", "-D", &b]).map(drop))
    }

    /// Each file tracked here whose content is as checked out: its path and
    /// the id git gives its content. One changed or deleted since is left out.
    pub fn contents(&self) -> Result<Vec<(String, String)>, String> {
        let changed = self.run(&["diff", "--name-only", "-z"])?;
        let changed: std::collections::BTreeSet<&str> = changed.split('\0').collect();
        // `<mode> <id> <stage>\t<path>`, each ended by NUL.
        let staged = self.run(&["ls-files", "-s", "-z"])?;
        let entry = |e: &str| {
            let (meta, path) = e.split_once('\t')?;
            Some((path.to_string(), meta.split(' ').nth(1)?.to_string())).filter(|(p, _)| !changed.contains(p.as_str()))
        };
        Ok(staged.split('\0').filter_map(entry).collect())
    }

    /// The commits `HEAD` holds that no branch, tag or remote-tracking ref
    /// holds, newest first, as `<sha> <subject>`.
    pub fn own_commits(&self) -> Result<Vec<String>, String> {
        self.lines(&["log", "--format=%H %s", "HEAD", "--not", "--branches", "--tags", "--remotes"])
    }

    /// The parents of the commit `rev`, in order.
    pub fn parents(&self, rev: &str) -> Result<Vec<String>, String> {
        let listed = self.run(&["rev-list", "--parents", "-n1", rev])?;
        Ok(listed.split_whitespace().skip(1).map(str::to_string).collect())
    }

    /// When the commit `rev` was committed, Unix seconds.
    pub fn committed_at(&self, rev: &str) -> Result<i64, String> {
        let said = self.run(&["log", "-1", "--format=%ct", rev])?;
        said.parse().map_err(|e| format!("git log -1 --format=%ct {rev}: {said}: {e}"))
    }

    /// Merges `branch`, of this repo (a worktree shares its branches), here
    /// as one merge commit with `message`; answers it and the conflicting
    /// paths it took this side's copy of. Those are taken only when every conflicting path matches a
    /// glob pathspec of `regenerated`; any other conflict aborts the merge.
    pub fn merge(&self, branch: &str, message: &str, regenerated: &[String]) -> Result<(String, Vec<String>), NoMerge> {
        let merged = self.run(&["merge", "--no-ff", "--no-edit", "-m", message, branch]);
        let Err(e) = merged else { return Ok((self.sha("HEAD").map_err(NoMerge::git)?, Vec::new())) };
        let unmerged = |specs: &[String]| -> Vec<String> {
            self.run_extra(&["diff", "--name-only", "--diff-filter=U", "--"], specs)
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        };
        let files = unmerged(&[]);
        let globs: Vec<String> = regenerated.iter().map(|g| format!(":(glob){g}")).collect();
        if !files.is_empty() && !globs.is_empty() && unmerged(&globs) == files {
            let taken = self
                .run_extra(&["checkout", "HEAD", "--"], &files)
                .and_then(|_| self.run_extra(&["add", "--"], &files))
                .and_then(|_| self.run(&["commit", "-q", "-m", message]));
            if taken.is_ok() {
                return Ok((self.sha("HEAD").map_err(NoMerge::git)?, files));
            }
        }
        let _ = self.run(&["merge", "--abort"]);
        Err(NoMerge { git: Some(e), files })
    }

    /// Whether `branch` merges onto `tip` here, without a work tree or a
    /// commit (`git merge-tree`), as [`Git::merge`] would merge it: one
    /// whose every conflicting path matches a glob pathspec of `regenerated`
    /// merges. Answers why not, naming every conflicting file.
    pub fn merges(&self, tip: &str, branch: &str, regenerated: &[String]) -> Result<(), NoMerge> {
        let args = ["merge-tree", "--write-tree", "--name-only", "--no-messages", tip, branch];
        // 0: it merges; 1: it conflicts, its tree then each conflicting path.
        let (code, said) = self.run_coded(&args, &[], Some(1)).map_err(NoMerge::git)?;
        if code == 0 {
            return Ok(());
        }
        let mut lines = said.lines().map(str::trim).filter(|l| !l.is_empty());
        let tree = lines.next().unwrap_or_default().to_string();
        let mut files: Vec<String> = lines.map(str::to_string).collect();
        files.dedup();
        if !files.is_empty() && !regenerated.is_empty() {
            let globs: Vec<String> = regenerated.iter().map(|g| format!(":(glob){g}")).collect();
            // The merged tree's paths that match, as a diff from the empty tree lists them:
            // `ls-tree` takes no glob pathspec.
            let empty = self.run(&["hash-object", "-t", "tree", "--stdin"]).map_err(NoMerge::git)?;
            let records = self
                .run_extra(&["diff", "--name-only", empty.as_str(), tree.as_str(), "--"], &globs)
                .map_err(NoMerge::git)?;
            if files.iter().all(|f| records.lines().any(|r| r == f)) {
                return Ok(());
            }
        }
        Err(NoMerge { git: None, files })
    }

    /// Amends `HEAD` with `paths` as they stand in the work tree, and
    /// `message`; answers the new commit.
    pub fn amend(&self, paths: &[String], message: &str) -> Result<String, String> {
        self.run_extra(&["add", "--"], paths)?;
        self.run(&["commit", "-q", "--amend", "-m", message])?;
        self.sha("HEAD")
    }

    /// Tags `sha` as `version` and pushes the tag to origin. A tag of
    /// `version` already on `sha`, here or on origin, is kept; one on another
    /// commit is refused, naming both. A tag made here that origin does not
    /// take is deleted again: the repo's tags are origin's.
    pub fn tag_pushed(&self, version: &str, sha: &str) -> Result<(), String> {
        let tag = format!("refs/tags/{version}");
        let on_other = |at: &str, there: &str| format!("{at}'s tag {version} is on {there}, not {sha}");
        let made = match self.sha(&tag) {
            Ok(here) if here != sha => return Err(on_other("this repo", &here)),
            Ok(_) => false,
            Err(_) => {
                self.run(&["tag", "-a", version, "-m", version, sha])?;
                true
            }
        };
        let pushed = self.origin_tag(version).and_then(|there| match there {
            Some(there) if there != sha => Err(on_other("origin", &there)),
            Some(_) => Ok(()),
            None => self.run(&["push", "--quiet", "origin", &tag]).map(drop),
        });
        if pushed.is_err() && made {
            let _ = self.run(&["tag", "-d", version]);
        }
        pushed
    }

    /// The commit origin's tag `version` is on now, if origin has it.
    pub fn origin_tag(&self, version: &str) -> Result<Option<String>, String> {
        let tag = format!("refs/tags/{version}");
        let listed = self.run(&["ls-remote", "origin", &tag, &format!("{tag}^{{}}")])?;
        // An annotated tag's peeled line (^{}) comes after it: the last line is the commit.
        Ok(listed.lines().last().and_then(|l| l.split_whitespace().next()).map(str::to_string))
    }

    /// Removes the worktree at `path`; of one already gone, git's record, and no other's.
    pub fn worktree_remove(&self, path: &Path) -> Result<(), String> {
        let remove = self.run(&["worktree", "remove", "--force", &path.to_string_lossy()]).map(drop);
        if path.exists() { remove } else { Ok(()) }
    }

    /// Every worktree git holds of this repo, main worktree first, each with
    /// its branch (`None`: detached).
    fn all_worktrees(&self) -> Result<Vec<(PathBuf, Option<String>)>, String> {
        let listed = self.run(&["worktree", "list", "--porcelain"])?;
        let tree = |entry: &str| {
            let path = entry.lines().find_map(|l| l.strip_prefix("worktree "))?;
            let branch = entry.lines().find_map(|l| l.strip_prefix("branch refs/heads/"));
            Some((PathBuf::from(path), branch.map(str::to_string)))
        };
        Ok(listed.split("\n\n").filter_map(tree).collect())
    }

    /// The worktrees git holds of this repo, other than its own, each with
    /// its branch (`None`: detached).
    pub fn worktrees(&self) -> Result<Vec<(PathBuf, Option<String>)>, String> {
        Ok(self.all_worktrees()?.into_iter().skip(1).collect())
    }

    /// Forgets a worker's worktree at `path` and its `branch`, whatever of
    /// them is left.
    pub fn forget(&self, path: &Path, branch: &str) {
        let _ = self.worktree_remove(path);
        let _ = self.run(&["branch", "-D", branch]);
    }

    /// Whether the worktree has changes not committed.
    pub fn dirty(&self) -> Result<bool, String> {
        self.dirty_besides(&[])
    }

    /// Whether the worktree has changes not committed, files not tracked among them, besides
    /// those a glob pathspec of `besides` matches (a checkout's `[gate] regenerated`). Files its
    /// ignore rules cover are none.
    pub fn dirty_besides(&self, besides: &[String]) -> Result<bool, String> {
        let excluded: Vec<String> = besides.iter().map(|g| format!(":(exclude,glob){g}")).collect();
        Ok(!self.run_extra(&["status", "--porcelain", "--untracked-files=normal", "--", "."], &excluded)?.is_empty())
    }

    /// What `dir` holds that this repo's ignore rules do not cover, as its work tree has them: the
    /// first such path, relative to `dir`, read as if `dir` were the work tree; `None`: every file
    /// there is ignored. Tracked or not here makes no difference.
    pub fn unignored(&self, dir: &Path) -> Result<Option<String>, String> {
        // Each path opens with `./`: git reads none as a pathspec's magic.
        let mut within = vec!["./".to_string()];
        while let Some(at) = within.pop() {
            let mut paths = Vec::new();
            for e in std::fs::read_dir(dir.join(&at)).map_err(|e| format!("{}: {e}", dir.join(&at).display()))? {
                let e = e.map_err(|e| e.to_string())?;
                // A dir is told by its slash, as the path need not be here: an ignored one is not read.
                let slash = if e.file_type().map_err(|e| e.to_string())?.is_dir() { "/" } else { "" };
                paths.push(format!("{at}{}{slash}", e.file_name().to_string_lossy()));
            }
            if paths.is_empty() {
                continue;
            }
            paths.sort();
            let mut args = vec!["-c", "core.quotePath=false", "check-ignore", "--no-index", "--"];
            args.extend(paths.iter().map(String::as_str));
            // 1: none of them is ignored.
            let (_, said) = self.run_coded(&args, &[], Some(1))?;
            let ignored: std::collections::BTreeSet<&str> = said.lines().collect();
            for p in paths.iter().filter(|p| !ignored.contains(p.as_str())) {
                if !p.ends_with('/') {
                    return Ok(Some(p["./".len()..].to_string()));
                }
                within.push(p.clone());
            }
        }
        Ok(None)
    }

    /// The commits of `head` not in `base`, newest first, one line each.
    pub fn commits(&self, base: &str, head: &str) -> Result<Vec<String>, String> {
        self.lines(&["log", "--oneline", "--no-decorate", &format!("{base}..{head}")])
    }

    /// The commits of `head` not in `base` along its first parents (its
    /// landings, on a line), newest first, one line each.
    pub fn landings(&self, base: &str, head: &str) -> Result<Vec<String>, String> {
        self.lines(&["log", "--first-parent", "--oneline", "--no-decorate", &format!("{base}..{head}")])
    }

    /// A commit of everything this worktree holds: `HEAD`, and on top of it,
    /// if it has changes not committed (those git does not track and does
    /// not ignore among them), one commit of them with `message`. Its work
    /// tree, index and branch are left as they are: the commit is made
    /// through an index of its own. Answers the commit.
    pub fn snapshot(&self, message: &str) -> Result<String, String> {
        let head = self.sha("HEAD")?;
        if !self.dirty()? {
            return Ok(head);
        }
        let index = PathBuf::from(self.run(&["rev-parse", "--absolute-git-dir"])?).join("factorium-snapshot-index");
        let own = [("GIT_INDEX_FILE", index.as_path())];
        let made = (|| {
            self.run_with(&["read-tree", &head], &own)?;
            self.run_with(&["add", "--all"], &own)?;
            let tree = self.run_with(&["write-tree"], &own)?;
            self.run(&["commit-tree", &tree, "-p", &head, "-m", message])
        })();
        let _ = std::fs::remove_file(&index);
        made
    }

    /// Keep the commits and uncommitted changes of the worktree at `path`, on `branch`, as `kept`
    /// before its removal (ADR 0021); one gone from disk has only its branch's commits.
    /// A previous removal may have failed after creating `kept` at an earlier HEAD.
    pub fn keep_work(&self, path: &Path, branch: &str, kept: &str, message: &str) -> Result<(), String> {
        let keep = |sha: &str| self.run(&["branch", "--no-track", "--force", kept, sha]).map(drop);
        if !path.exists() {
            return keep(&self.sha(&format!("refs/heads/{branch}"))?);
        }
        let tree = self.at(path);
        if tree.dirty()? {
            tree.run(&["add", "-A"])?;
            tree.run(&["commit", "--quiet", "--no-verify", "-m", message])?;
        }
        keep(&tree.sha("HEAD")?)
    }

    /// The tip of `branch` on origin, without fetching it; `None`: origin has none.
    pub fn origin_tip(&self, branch: &str) -> Result<Option<String>, String> {
        let listed = self.run(&["ls-remote", "origin", &format!("refs/heads/{branch}")])?;
        Ok(listed.split_whitespace().next().map(str::to_string))
    }

    /// The URL of origin.
    pub fn origin(&self) -> Result<String, String> {
        self.run(&["remote", "get-url", "origin"])
    }

    /// The files with changes not committed: changed since `HEAD`, staged or
    /// not, then those git does not track (and does not ignore).
    pub fn changes(&self) -> Result<Vec<String>, String> {
        let changed = self.run(&["diff", "--name-only", "HEAD"])?;
        let untracked = self.run(&["ls-files", "--others", "--exclude-standard"])?;
        Ok(changed.lines().chain(untracked.lines()).map(str::to_string).collect())
    }

    /// How many commits of `head` are in none of `bases`.
    pub fn ahead(&self, bases: &[&str], head: &str) -> Result<u64, String> {
        let args = [&["rev-list", "--count", head, "--not"], bases].concat();
        self.run(&args)?.parse().map_err(|e| format!("{e}"))
    }

    /// Origin's tags that look like versions, newest by version first, as
    /// the last [`Git::fetch_all`] fetched them. This repo's version tags are
    /// made origin's first, a local one origin lacks dropped and one origin
    /// moved moved, so a clone made from here holds origin's alone. Reads no
    /// network.
    pub fn version_tags(&self) -> Result<Vec<String>, String> {
        use std::fmt::Write as _;
        let listed = self.run(&[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            &format!("{ORIGIN_TAGS}v*"),
            VERSION_TAGS,
        ])?;
        let (mut origin, mut local) = (BTreeMap::new(), BTreeMap::new());
        for (refname, object) in listed.lines().filter_map(|l| l.split_once(' ')) {
            if let Some(name) = refname.strip_prefix(ORIGIN_TAGS) {
                origin.insert(name, object);
            } else if let Some(name) = refname.strip_prefix("refs/tags/") {
                local.insert(name, object);
            }
        }
        let mut updates = String::new();
        for name in local.keys().filter(|n| !origin.contains_key(*n)) {
            let _ = writeln!(updates, "delete refs/tags/{name}");
        }
        for (name, object) in &origin {
            if local.get(name) != Some(object) {
                let _ = writeln!(updates, "update refs/tags/{name} {object}");
            }
        }
        if !updates.is_empty() {
            self.run_stdin(&["update-ref", "--stdin"], updates.as_bytes())?;
        }
        self.lines(&["tag", "--list", "v[0-9]*", "--sort=-version:refname"])
    }

    /// The local branch checked out here, if any.
    pub fn branch(&self) -> Option<String> {
        self.run(&["symbolic-ref", "--quiet", "--short", "HEAD"]).ok()
    }
}

/// How a local branch stands to the tip it follows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lag {
    /// At the tip, ahead of it only, or absent: nothing to do.
    Even,
    /// Behind the tip by this many commits, and nothing of its own: it can
    /// fast-forward.
    Behind(u64),
    /// Commits of its own not on the tip: left as it is.
    Diverged { behind: u64, ours: u64 },
    /// Behind, but checked out over changes not committed: left as it is.
    Dirty { behind: u64 },
}

impl Git {
    /// The worktree where local `branch` is checked out, if one has it.
    fn checked_out(&self, branch: &str) -> Option<PathBuf> {
        self.all_worktrees().ok()?.into_iter().find_map(|(p, b)| (b.as_deref() == Some(branch)).then_some(p))
    }

    /// How local `branch` stands to `tip`.
    pub fn lag(&self, branch: &str, tip: &str) -> Result<Lag, String> {
        // Both sides in one git: a tick asks this of every checkout's base.
        let local = format!("refs/heads/{branch}");
        let ends = read_ref(&self.dir, &local).zip(self.resolve(tip));
        let range = ends.as_ref().map_or_else(|| format!("{local}...{tip}"), |(at, tip)| format!("{at}...{tip}"));
        let count = || self.run(&["rev-list", "--left-right", "--count", &range]);
        let counted = match ends {
            // Fixed by the two commits: asked once.
            Some(_) => once(&self.dir, &format!("rev-list --left-right --count {range}"), |_| false, count),
            None => count(),
        };
        let counted = match counted {
            Ok(counted) => counted,
            Err(_) if self.sha(&local).is_err() => return Ok(Lag::Even),
            Err(e) => return Err(e),
        };
        let mut sides = counted.split_whitespace().map(str::parse::<u64>);
        let (Some(Ok(ours)), Some(Ok(behind))) = (sides.next(), sides.next()) else {
            return Err(format!("git rev-list --left-right --count {local}...{tip}: answered {counted:?}"));
        };
        if behind == 0 || ours > 0 {
            return Ok(if behind == 0 { Lag::Even } else { Lag::Diverged { behind, ours } });
        }
        match self.checked_out(branch) {
            Some(tree) if self.at(tree.clone()).dirty()? => Ok(Lag::Dirty { behind }),
            _ => Ok(Lag::Behind(behind)),
        }
    }

    /// Fast-forwards local `branch` to `tip`, and no further, where nothing
    /// is lost: the worktree it is checked out in moves with it; one with
    /// commits of its own or checked out over changes is left as it is.
    /// Answers how it stood.
    pub fn follow(&self, branch: &str, tip: &str) -> Result<Lag, String> {
        let lag = self.lag(branch, tip)?;
        if let Lag::Behind(_) = lag {
            let tip = self.sha(tip)?;
            match self.checked_out(branch) {
                Some(tree) => self.at(tree).run(&["merge", "--ff-only", "--quiet", &tip])?,
                None => {
                    // Required to be what it was read as: one moved since is left.
                    let at = self.sha(&format!("refs/heads/{branch}"))?;
                    if !self.is_ancestor(&at, &tip) {
                        return self.lag(branch, &tip);
                    }
                    self.run(&["update-ref", &format!("refs/heads/{branch}"), &tip, &at])?
                }
            };
        }
        Ok(lag)
    }
}

/// Loose or packed ref `name` (`refs/heads/…` or `refs/remotes/…`) read without spawning git;
/// `None` where git must be asked (worktree `.git` file, reftable, symbolic or missing ref).
fn read_ref(dir: &Path, name: &str) -> Option<String> {
    if !(name.starts_with("refs/heads/") || name.starts_with("refs/remotes/")) || name.contains("..") {
        return None;
    }
    let git = dir.join(".git");
    match std::fs::read_to_string(git.join(name)) {
        Ok(loose) => object_id(loose.trim()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let packed = std::fs::read_to_string(git.join("packed-refs")).ok()?;
            object_id(packed.lines().find_map(|l| l.split_once(' ').filter(|(_, n)| *n == name))?.0)
        }
        Err(_) => None,
    }
}

fn object_id(id: &str) -> Option<String> {
    (matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())).then(|| id.to_ascii_lowercase())
}

/// Answers fixed by the object ids they name, cached up to 512 entries.
fn once(
    dir: &Path,
    question: &str,
    fixed: impl Fn(&str) -> bool,
    ask: impl FnOnce() -> Result<String, String>,
) -> Result<String, String> {
    type Answers = Mutex<HashMap<(PathBuf, String), Result<String, String>>>;
    static ANSWERS: OnceLock<Answers> = OnceLock::new();
    let answers = ANSWERS.get_or_init(Mutex::default);
    let key = (dir.to_path_buf(), question.to_string());
    if let Some(answer) = answers.lock().expect("nothing panics holding it").get(&key) {
        return answer.clone();
    }
    let answer = ask();
    if answer.as_ref().is_ok() || answer.as_ref().is_err_and(|e| fixed(e)) {
        let mut kept = answers.lock().expect("nothing panics holding it");
        if kept.len() >= 512 {
            kept.clear();
        }
        kept.insert(key, answer.clone());
    }
    answer
}
