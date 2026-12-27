//! git's answers read without running it: a branch's commit as the repo's
//! ref files hold it, loose or packed, and what git answers of fixed
//! commits, are what git itself answers.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use factorium_host::{Git, Lag};

/// A fresh directory for `name`, and git there as a host whose home it holds.
fn scratch(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("factorium-host-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("home")).unwrap();
    (dir.join("home"), dir)
}

fn head(git: &Git) -> String {
    git.run(&["rev-parse", "HEAD"]).unwrap()
}

fn commit(git: &Git, file: &str, text: &str) -> String {
    std::fs::write(git.dir.join(file), text).unwrap();
    git.run(&["add", file]).unwrap();
    git.run(&["commit", "--quiet", "-m", file]).unwrap();
    head(git)
}

/// The git commands `f` ran as the host whose home is `home`, by name, as
/// git's own trace of each tells them.
fn ran(home: &Path, f: impl FnOnce()) -> Vec<String> {
    let trace = home.join("trace");
    let _ = std::fs::remove_file(&trace);
    std::fs::write(home.join(".gitconfig"), format!("[trace2]\n\tnormalTarget = {}\n", trace.display())).unwrap();
    f();
    std::fs::remove_file(home.join(".gitconfig")).unwrap();
    let traced = std::fs::read_to_string(&trace).unwrap_or_default();
    traced
        .lines()
        .filter_map(|l| l.split(" cmd_name ").nth(1))
        .map(|c| c.split(' ').next().unwrap().to_string())
        .collect()
}

#[test]
fn a_branch_is_read_as_git_reads_it_loose_over_packed_and_in_a_worktree_from_git() {
    let (home, dir) = scratch("refs");
    let git = Git::new(&home, dir.join("repo"));
    git.init("one").unwrap();
    let one = head(&git);
    git.run(&["branch", "kept"]).unwrap();
    git.run(&["pack-refs", "--all"]).unwrap();
    let read = ran(&home, || assert_eq!(git.sha("refs/heads/kept").unwrap(), one, "packed"));
    assert!(read.is_empty(), "read from its packed line, not asked of git: {read:?}");
    let two = commit(&git, "f", "at two\n");
    let branch = format!("refs/heads/{}", git.run(&["symbolic-ref", "--short", "HEAD"]).unwrap());
    assert_eq!(git.sha(&branch).unwrap(), two, "loose, over its packed line");
    assert!(git.sha("refs/heads/none").is_err(), "no such branch");
    // A name that climbs out of the refs is no ref, whatever file it reaches.
    git.run(&["update-ref", "ORIG_HEAD", &one]).unwrap();
    assert!(git.sha("refs/heads/../../ORIG_HEAD").is_err());
    // A loose ref that does not read is never answered by its packed line.
    let loose = git.dir.join(".git").join(&branch);
    git.run(&["pack-refs", "--all"]).unwrap();
    let three = commit(&git, "f", "at three\n");
    std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert_ne!(git.sha(&branch).ok(), Some(two.clone()), "not the packed line");
    std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(git.sha(&branch).unwrap(), three);
    // A worktree's `.git` is a file: git is asked, and answers the same.
    let tree = dir.join("tree");
    git.run(&["worktree", "add", "--quiet", "--detach", &tree.to_string_lossy(), &one]).unwrap();
    assert_eq!(git.at(&tree).sha("refs/heads/kept").unwrap(), one);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn what_git_answers_of_fixed_commits_is_asked_once() {
    let (home, dir) = scratch("once");
    let git = Git::new(&home, dir.join("repo"));
    git.init("one").unwrap();
    let one = head(&git);
    git.run(&["branch", "kept"]).unwrap();
    let two = commit(&git, "f", "at two\n");
    let branch = format!("refs/heads/{}", git.run(&["symbolic-ref", "--short", "HEAD"]).unwrap());
    // `kept` is one commit behind the branch, and none ahead of it.
    assert_eq!(git.lag("kept", &branch).unwrap(), Lag::Behind(1));
    assert_eq!(git.lag("none", &two).unwrap(), Lag::Even, "no such local branch");
    assert!(git.lag("kept", "refs/heads/none").is_err(), "no such tip");
    assert_eq!(git.shown(&branch, "f").as_deref(), Some("at two"));
    assert_eq!(git.shown(&one, "f"), None, "the file is not at one");
    assert_eq!(git.file_at(&one, "f").unwrap(), None);
    assert_eq!(git.file_at(&branch, "f").unwrap().as_deref(), Some("at two"));
    assert!(git.file_at("refs/heads/none", "f").is_err());
    assert!(git.file_at(&"0".repeat(40), "f").is_err());
    // Asked again, git is not, but for where the branch behind is checked
    // out, which may change.
    let again = ran(&home, || {
        assert_eq!(git.lag("kept", &branch).unwrap(), Lag::Behind(1));
        assert_eq!(git.shown(&two, "f").as_deref(), Some("at two"));
        assert_eq!(git.shown(&one, "f"), None);
        assert_eq!(git.file_at(&one, "f").unwrap(), None);
    });
    assert_eq!(again, ["worktree"]);
    // A branch whose name is as long as an object id is still a branch: it moves.
    let long = "g".repeat(40);
    git.run(&["branch", &long, &one]).unwrap();
    assert_eq!(git.shown(&long, "f"), None);
    git.run(&["branch", "--force", &long, &two]).unwrap();
    assert_eq!(git.shown(&long, "f").as_deref(), Some("at two"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_fetch_with_tags_refused_fetches_the_branch_without_them() {
    let (home, dir) = scratch("fetch");
    let origin = Git::new(&home, dir.join("origin"));
    origin.init("one").unwrap();
    let one = head(&origin);
    origin.run(&["tag", "release"]).unwrap();
    origin.run(&["tag", "v1"]).unwrap();
    let clone = |name: &str| {
        let at: &Path = &dir;
        Git::new(&home, at).run(&["clone", "--quiet", &origin.dir.to_string_lossy(), name]).unwrap();
        Git::new(&home, at.join(name))
    };
    let here = clone("here");
    let branch = origin.run(&["symbolic-ref", "--short", "HEAD"]).unwrap();
    // Origin moves its tag: fetching tags would clobber this one's.
    let two = commit(&origin, "f", "at two\n");
    origin.run(&["tag", "--force", "release"]).unwrap();
    origin.run(&["tag", "--force", "v1"]).unwrap();
    origin.run(&["tag", "v2"]).unwrap();
    here.run(&["tag", "v9", &one]).unwrap();
    assert_eq!(here.fetch(&branch).unwrap(), two);
    assert_eq!(here.sha("refs/tags/release").unwrap(), one, "its tag left as it was");
    assert_eq!(here.sha("refs/tags/v9").unwrap(), one, "a fetch drops no tag of this repo's");
    // Its version tags made origin's as they are read, with no fetch: moved, fetched, and one origin lacks dropped.
    let mut tags = Vec::new();
    let read = ran(&home, || tags = here.version_tags().unwrap());
    assert_eq!(tags, ["v2", "v1"]);
    assert!(!read.iter().any(|c| c == "fetch"), "no fetch: {read:?}");
    assert_eq!((here.sha("refs/tags/v1").unwrap(), here.sha("refs/tags/v2").unwrap()), (two.clone(), two));
    assert!(here.sha("refs/tags/v9").is_err());
    let fetched = ran(&home, || assert!(here.fetch("none").is_err(), "origin has no such branch"));
    assert_eq!(fetched.iter().filter(|c| *c == "fetch").count(), 1, "not again without tags: {fetched:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_fetch_and_a_push_of_a_repo_wait_for_the_one_moving_its_tracking_refs_and_all_succeed() {
    type Move = fn(&Git, &str) -> Result<(), String>;
    let fetch: Move = |git, branch| git.fetch(branch).map(drop);
    let push: Move = |git, branch| {
        let was = git.origin_tip(branch)?;
        git.push_requiring(&commit(git, "g", "pushed\n"), branch, was.as_deref())
    };
    for (name, first, second) in
        [("fetch-fetch", fetch, fetch), ("push-fetch", push, fetch), ("fetch-push", fetch, push)]
    {
        let (home, dir) = scratch(name);
        let origin = Git::new(&home, dir.join("origin"));
        origin.init("one").unwrap();
        // Its checked-out branch takes a push.
        origin.run(&["config", "receive.denyCurrentBranch", "ignore"]).unwrap();
        Git::new(&home, &dir).run(&["clone", "--quiet", &origin.dir.to_string_lossy(), "here"]).unwrap();
        let here = Git::new(&home, dir.join("here"));
        let branch = origin.run(&["symbolic-ref", "--short", "HEAD"]).unwrap();
        let tracking = format!("refs/remotes/origin/{branch}");
        // The first to update the tracking ref stops there, the ref's lock held, until `hold` goes.
        let (hold, entered) = (dir.join("hold"), dir.join("entered"));
        let hook = here.dir.join(".git/hooks/reference-transaction");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        let once = dir.join("once");
        let (once, entered_at, hold_at) = (once.display(), entered.display(), hold.display());
        let script = format!(
            "#!/bin/sh\ngrep -q {tracking} && [ \"$1\" = prepared ] && mkdir {once} 2>/dev/null || exit 0\n\
             touch {entered_at}\nwhile [ -e {hold_at} ]; do sleep 0.01; done\n"
        );
        std::fs::write(&hook, script).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(&hold, "").unwrap();
        if name != "push-fetch" {
            commit(&origin, "f", "at two\n");
        }
        let start = |of: Move| {
            let (git, branch, (tx, rx)) = (here.clone(), branch.clone(), std::sync::mpsc::channel());
            std::thread::spawn(move || tx.send(of(&git, &branch)).unwrap());
            rx
        };
        let first = start(first);
        while !entered.exists() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if name != "fetch-push" {
            commit(&origin, "f", "at three\n");
        }
        let second = start(second);
        // Unlocked, the second meets the first's ref lock and is refused at once; locked, it waits.
        let early = second.recv_timeout(std::time::Duration::from_millis(500)).ok();
        std::fs::remove_file(&hold).unwrap();
        assert_eq!(first.recv().unwrap(), Ok(()), "{name}");
        assert_eq!(early.unwrap_or_else(|| second.recv().unwrap()), Ok(()), "{name}");
        assert_eq!(here.sha(&tracking).unwrap(), head(&origin), "{name}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn a_tag_already_on_the_commit_is_kept_and_one_on_another_is_refused_naming_both() {
    let (home, dir) = scratch("tag");
    let origin = Git::new(&home, dir.join("origin"));
    origin.init("one").unwrap();
    Git::new(&home, &dir).run(&["clone", "--quiet", &origin.dir.to_string_lossy(), "here"]).unwrap();
    let here = Git::new(&home, dir.join("here"));
    let one = head(&here);
    // A tag this clone has already on the commit: kept, and taken to origin.
    here.run(&["tag", "v0.1.0", &one]).unwrap();
    here.tag_pushed("v0.1.0", &one).unwrap();
    assert_eq!(origin.run(&["rev-parse", "v0.1.0^{commit}"]).unwrap(), one);
    // Tagged again, here and on origin: nothing to do.
    here.tag_pushed("v0.1.0", &one).unwrap();
    // Origin's tag on the commit, none here: kept.
    origin.run(&["tag", "v0.1.1", &one]).unwrap();
    here.tag_pushed("v0.1.1", &one).unwrap();
    // A tag on another commit, here or on origin: refused, naming both.
    let two = commit(&here, "f", "at two\n");
    let why = here.tag_pushed("v0.1.0", &two).unwrap_err();
    assert!(why.contains(&one) && why.contains(&two), "{why}");
    here.run(&["tag", "--delete", "v0.1.1"]).unwrap();
    let why = here.tag_pushed("v0.1.1", &two).unwrap_err();
    assert!(why.contains("origin") && why.contains(&one) && why.contains(&two), "{why}");
    assert!(here.sha("refs/tags/v0.1.1").is_err(), "the tag made here that origin did not take is gone");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_branch_merges_when_every_conflict_is_in_a_regenerated_path_and_not_when_one_is_not() {
    let (home, dir) = scratch("merges");
    let git = Git::new(&home, dir.join("repo"));
    git.init("one").unwrap();
    std::fs::create_dir_all(git.dir.join("rec")).unwrap();
    commit(&git, "rec/gen.json", "base\n");
    commit(&git, "src.txt", "base\n");
    git.run(&["branch", "side"]).unwrap();
    commit(&git, "rec/gen.json", "tip\n");
    let tip = head(&git);
    git.run(&["checkout", "--quiet", "side"]).unwrap();
    commit(&git, "rec/gen.json", "side\n");
    let regenerated = vec!["rec/*.json".to_string()];
    // Its one conflict is a regenerated record: it merges; with no records, it does not.
    git.merges(&tip, "side", &regenerated).unwrap();
    let no = git.merges(&tip, "side", &[]).unwrap_err();
    assert_eq!(no.files, ["rec/gen.json"]);
    assert!(no.git.is_none());
    // A record that names no conflicting path does not take the conflict.
    let no = git.merges(&tip, "side", &["other/*.json".to_string()]).unwrap_err();
    assert_eq!(no.files, ["rec/gen.json"]);
    // A second conflict outside the records: it does not merge, naming both.
    commit(&git, "src.txt", "side\n");
    git.run(&["checkout", "--quiet", &tip]).unwrap();
    let tip = commit(&git, "src.txt", "tip\n");
    let no = git.merges(&tip, "side", &regenerated).unwrap_err();
    assert_eq!(no.files, ["rec/gen.json", "src.txt"]);
    // Outside a git repo, git itself fails: its error is kept with no conflicting files.
    let no = git.at(&dir).merges(&tip, "side", &[]).unwrap_err();
    assert!(no.git.is_some() && no.files.is_empty(), "{no}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn worktree_remove_drops_a_gone_worktrees_record_and_errors_only_on_an_existing_failure() {
    let (home, dir) = scratch("worktree-remove");
    let git = Git::new(&home, dir.join("repo"));
    git.init("one").unwrap();
    let one = head(&git);
    let add = |name: &str| {
        let at = dir.join(name);
        git.run(&["worktree", "add", "--quiet", "-b", name, &at.to_string_lossy(), &one]).unwrap();
        at
    };
    let live = add("live");
    let gone = add("gone");
    let other = add("other");
    git.worktree_remove(&live).unwrap();
    assert!(!live.exists());
    // One already gone from disk loses only its own record, leaving another gone one's intact.
    let gone_real = gone.canonicalize().unwrap();
    std::fs::remove_dir_all(&gone).unwrap();
    std::fs::remove_dir_all(&other).unwrap();
    git.worktree_remove(&gone_real).unwrap();
    let listed = git.worktrees().unwrap();
    assert!(!listed.iter().any(|(_, b)| b.as_deref() == Some("gone")), "{listed:?}");
    assert!(listed.iter().any(|(_, b)| b.as_deref() == Some("other")), "{listed:?}");
    // A missing path git holds no record of is already removed.
    git.worktree_remove(&gone_real).unwrap();
    // An existing directory that is not a worktree refuses rather than being swallowed.
    let stray = dir.join("stray");
    std::fs::create_dir(&stray).unwrap();
    assert!(git.worktree_remove(&stray).is_err(), "existing non-worktree must error");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A checkout moves no time of a file whose content `rev` keeps, though its times are not the index's.
#[test]
fn a_worktree_detached_on_a_rev_writes_no_file_whose_content_it_keeps() {
    let (home, dir) = scratch("detached");
    let git = Git::new(&home, dir.join("repo"));
    git.init("one").unwrap();
    commit(&git, "kept", "kept\n");
    let two = commit(&git, "changed", "two\n");
    commit(&git, "changed", "three\n");
    let (kept, long_ago) =
        (git.dir.join("kept"), std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000));
    std::fs::File::open(&kept).unwrap().set_modified(long_ago).unwrap();
    git.detached(&two).unwrap();
    assert_eq!(std::fs::read_to_string(git.dir.join("changed")).unwrap(), "two\n");
    assert_eq!(std::fs::metadata(&kept).unwrap().modified().unwrap(), long_ago, "left be");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_git_dated_at_a_time_commits_at_it_and_answers_it() {
    let (home, dir) = scratch("dated");
    let git = Git::new(&home, dir.join("repo")).dated_at(1_700_000_000);
    git.init("one").unwrap();
    let one = commit(&git, "f", "one\n");
    assert_eq!(git.committed_at(&one).unwrap(), 1_700_000_000);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn version_tags_skips_update_ref_when_synced_and_batches_changes_into_one_call() {
    let (home, dir) = scratch("version-tags");
    let origin = Git::new(&home, dir.join("origin"));
    origin.init("one").unwrap();
    let one = head(&origin);
    origin.run(&["tag", "v0.1.0"]).unwrap();
    origin.run(&["tag", "v0.2.0"]).unwrap();
    let branch = origin.run(&["symbolic-ref", "--short", "HEAD"]).unwrap();
    Git::new(&home, &dir).run(&["clone", "--quiet", &origin.dir.to_string_lossy(), "here"]).unwrap();
    let here = Git::new(&home, dir.join("here"));
    here.fetch(&branch).unwrap();
    assert_eq!(here.version_tags().unwrap(), ["v0.2.0", "v0.1.0"]);

    // When local refs/tags/v* already match refs/remotes/origin/tags/v*, no update-ref runs.
    let mut tags = Vec::new();
    let synced = ran(&home, || tags = here.version_tags().unwrap());
    assert_eq!(tags, ["v0.2.0", "v0.1.0"]);
    assert_eq!(synced.iter().filter(|c| *c == "update-ref").count(), 0, "no update-ref when synced: {synced:?}");

    // Origin adds multiple tags, moves an existing one, and local holds extra tags origin lacks:
    // all changes apply in a single update-ref invocation and return newest-first by version.
    let two = commit(&origin, "f", "at two\n");
    origin.run(&["tag", "--force", "v0.2.0", &two]).unwrap();
    origin.run(&["tag", "v0.10.0", &two]).unwrap();
    origin.run(&["tag", "v0.3.0", &two]).unwrap();
    origin.run(&["tag", "--delete", "v0.1.0"]).unwrap();
    here.run(&["tag", "v0.99.0", &one]).unwrap();
    here.fetch(&branch).unwrap();

    let changed = ran(&home, || tags = here.version_tags().unwrap());
    assert_eq!(tags, ["v0.10.0", "v0.3.0", "v0.2.0"]);
    assert_eq!(
        changed.iter().filter(|c| *c == "update-ref").count(),
        1,
        "all adds, moves and deletes in one update-ref: {changed:?}"
    );
    assert_eq!(here.sha("refs/tags/v0.2.0").unwrap(), two);
    assert_eq!(here.sha("refs/tags/v0.3.0").unwrap(), two);
    assert_eq!(here.sha("refs/tags/v0.10.0").unwrap(), two);
    assert!(here.sha("refs/tags/v0.1.0").is_err(), "deleted on origin");
    assert!(here.sha("refs/tags/v0.99.0").is_err(), "local-only tag dropped");

    // Calling again once synced spawns no update-ref.
    let again = ran(&home, || tags = here.version_tags().unwrap());
    assert_eq!(tags, ["v0.10.0", "v0.3.0", "v0.2.0"]);
    assert_eq!(again.iter().filter(|c| *c == "update-ref").count(), 0, "synced again: {again:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}
