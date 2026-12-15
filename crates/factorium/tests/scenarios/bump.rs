//! A checkout that pins another checkout by git rev: once that one moves
//! past the pin, the tick files one issue in the dependent to bump it, and
//! no second while one is open. One that declares a cut is followed at its
//! cuts; one that declares none, at its base tip.

use std::path::Path;

use crate::fixture::World;

/// Commits `Cargo.toml` pinning `url` at `rev` (and, sorted first, a repo
/// no checkout is) in `app`, and pushes it to app's proving branch.
fn pin(w: &World, app: &Path, url: &str, rev: &str) {
    let toml = format!(
        "[workspace.dependencies]\naaa = {{ git = \"https://example.com/aaa\", rev = \"0123abc\" }}\n\
         lib = {{ git = \"{url}\", rev = \"{rev}\" }}\nlib-core = {{ git = \"{url}\", rev = \"{rev}\" }}\n"
    );
    w.commit(app, "Cargo.toml", &toml);
    w.git(app, &["push", "-q", "origin", "HEAD:refs/heads/proving"]).unwrap();
    w.git(app, &["fetch", "-q", "origin", "proving"]).unwrap();
}

/// Commits `file` on lib's base and pushes it, as a promotion would; answers the new tip.
fn moves(w: &World, lib: &Path, file: &str) -> String {
    w.commit(lib, file, file);
    // As landed: proving holds it too, so no promotion merges it.
    for branch in ["main", "proving"] {
        w.git(lib, &["push", "-q", "origin", &format!("HEAD:refs/heads/{branch}")]).unwrap();
    }
    w.git(lib, &["fetch", "-q", "origin", "main"]).unwrap();
    w.remote_tip("lib", "main")
}

#[tokio::test]
async fn a_pin_behind_its_checkouts_base_gets_one_bump_issue() {
    let w = World::new();
    let lib = w.checkout("lib").await;
    let app = w.checkout("app").await;
    // Cargo's URL of lib's remote, written otherwise than git's: a scheme, a user, no `.git`, a `/`.
    let remote = w.git(&lib, &["remote", "get-url", "origin"]).unwrap();
    let url = format!("ssh://me@{}/", remote.strip_suffix(".git").unwrap());
    // lib declares no cut, and pins only a repo no checkout is: app, another checkout, is not it.
    w.commit(&lib, "factorium.toml", "[gate]\nfast = \"true\"\n");
    w.commit(&lib, "Cargo.toml", "[dependencies]\nx = { git = \"https://example.com/x\", rev = \"0123abc\" }\n");
    for branch in ["main", "proving"] {
        w.git(&lib, &["push", "-q", "origin", &format!("HEAD:refs/heads/{branch}")]).unwrap();
        w.git(&lib, &["fetch", "-q", "origin", branch]).unwrap();
    }
    let first = w.remote_tip("lib", "main");

    pin(&w, &app, &url, &first);
    let t = w.tick().await;
    assert!(t.bumped.is_empty(), "pinned at lib's tip: {:?}", t.bumped);

    // Pinned at a commit off lib's base, which moves: not behind it.
    w.git(&lib, &["checkout", "-q", "-b", "side"]).unwrap();
    w.commit(&lib, "side", "x");
    let side = w.git(&lib, &["rev-parse", "HEAD"]).unwrap();
    w.git(&lib, &["checkout", "-q", "main"]).unwrap();
    let second = moves(&w, &lib, "a");
    pin(&w, &app, &url, &side);
    assert!(w.tick().await.bumped.is_empty(), "diverged from lib's base");

    pin(&w, &app, &url, &first);
    let t = w.tick().await;
    assert_eq!(t.bumped.len(), 1, "{:?}", t.bumped);
    let issue = &t.bumped[0];
    assert_eq!(issue["checkout"], "app");
    assert_eq!(issue["title"], format!("Bump lib to its base tip ({second})"));
    let body = issue["body"].as_str().unwrap();
    assert!(body.contains("write a") && body.contains("1 landing(s)") && body.contains(&first), "{body}");
    assert!(!body.contains("--help"), "lib installs no program: {body}");

    moves(&w, &lib, "b");
    assert!(w.tick().await.bumped.is_empty(), "one is open");
    let open = w.app.issue_list(Some("app"), false).await.unwrap();
    assert_eq!(open.as_array().unwrap().len(), 1, "{open}");
}

/// Lands #`number` of lib, then promotes it by hand: lib's base moves, with no cut.
async fn promoted(w: &World, number: u64, file: &str) -> String {
    let landed = w.lands("lib", number, file).await.commit;
    assert_eq!(w.app.promote("lib").await.unwrap()["tip"], landed.as_str());
    landed
}

#[tokio::test]
async fn a_pin_of_a_checkout_that_cuts_is_bumped_to_its_latest_cut_alone() {
    let w = World::new();
    let lib = w.checkout("lib").await;
    let app = w.checkout("app").await;
    w.kit().await;
    let url = w.git(&lib, &["remote", "get-url", "origin"]).unwrap();
    // lib cuts, and installs its program by a formula of another name than the checkout's.
    let toml = "[gate]\nfast = \"true\"\n\n[cut]\nsteps = [\"true\"]\nformula = \"me/tap/libtool\"\n";
    w.commit(&lib, "factorium.toml", toml);
    w.host.programs.brew.lock().unwrap().tap.insert("me/tap/libtool".into(), "0.1.0".into());
    for branch in ["main", "proving"] {
        w.git(&lib, &["push", "-q", "origin", &format!("HEAD:refs/heads/{branch}")]).unwrap();
        w.git(&lib, &["fetch", "-q", "origin", branch]).unwrap();
    }
    let start = w.remote_tip("lib", "main");
    pin(&w, &app, &url, &start);
    // Four at work on lib, the last never landed: lib is never idle, so it cuts only by hand.
    for title in ["a", "b", "c", "d"] {
        w.app.issue_add("lib", title, "body", false, &[]).await.unwrap();
        w.tick().await;
    }

    // Two landings move lib's base, no cut made: no bump.
    promoted(&w, 1, "a").await;
    let second = promoted(&w, 2, "b").await;
    assert!(w.tick().await.bumped.is_empty(), "lib has no cut yet");

    // An old bump to lib's base tip, open: no cut bump beside it.
    let old = w.app.issue_add("app", &format!("Bump lib to its base tip ({second})"), "old", false, &[]).await.unwrap();
    let cut = w.app.cut("lib").await.unwrap();
    assert_eq!(cut["version"], "v0.1.0", "{cut}");
    let commit = w.git(&w.dir.join("remotes/lib.git"), &["rev-parse", "v0.1.0^{commit}"]).unwrap();
    let commit = commit.trim();
    assert!(w.tick().await.bumped.is_empty(), "an old bump is open");
    w.app.issue_close("app", old["number"].as_u64().unwrap(), "old").await.unwrap();

    // The cut: one bump, to its commit, titled with its version.
    let t = w.tick().await;
    assert_eq!(t.bumped.len(), 1, "{:?}", t.bumped);
    let issue = &t.bumped[0];
    assert_eq!(issue["title"], format!("Bump lib to its cut v0.1.0 ({commit})"));
    let body = issue["body"].as_str().unwrap();
    assert!(
        body.contains("2 landing(s)") && body.contains(&start) && body.contains(&format!("Move the pin to {commit}")),
        "{body}"
    );
    let manual = "If `libtool --help` lists a topic on moving its pin (a `bump`), run it first and follow its steps.";
    assert!(body.contains(manual), "{body}");

    // Bumped, and closed: another landing on lib, no cut, files none.
    pin(&w, &app, &url, commit);
    w.app.issue_close("app", issue["number"].as_u64().unwrap(), "bumped").await.unwrap();
    promoted(&w, 3, "c").await;
    assert!(w.tick().await.bumped.is_empty(), "lib's latest cut is pinned");
}

/// Installs flux-toolchain `version`, built from Flux at `rev`, as Homebrew
/// lays it out: its keg's inputs.json, and the opt link moved to it.
fn toolchain(w: &World, version: &str, rev: &str) {
    let keg = w.dir.join("brew/Cellar/flux-toolchain").join(version);
    std::fs::create_dir_all(keg.join("share/flux-toolchain")).unwrap();
    let inputs = format!(
        "{{\n  \"nightly\": \"nightly-2026-12-05\",\n  \"flux\": \"{rev}\",\n  \"rust\": \"nightly-2026-11-23\"\n}}\n"
    );
    std::fs::write(keg.join("share/flux-toolchain/inputs.json"), inputs).unwrap();
    let opt = w.dir.join("brew/opt/flux-toolchain");
    std::fs::create_dir_all(opt.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(&opt);
    std::os::unix::fs::symlink(&keg, &opt).unwrap();
}

/// Commits `Cargo.toml` pinning Flux's crates at `rev` in `app`, and pushes it to app's proving branch.
fn pin_flux(w: &World, app: &Path, rev: &str) {
    let toml = format!(
        "[workspace.dependencies]\nflux-rs = {{ git = \"https://github.com/flux-rs/flux.git\", rev = \"{rev}\" }}\n\
         flux-core = {{ git = \"https://github.com/flux-rs/flux.git\", rev = \"{rev}\" }}\n"
    );
    w.commit(app, "Cargo.toml", &toml);
    w.git(app, &["push", "-q", "origin", "HEAD:refs/heads/proving"]).unwrap();
    w.git(app, &["fetch", "-q", "origin", "proving"]).unwrap();
}

#[tokio::test]
async fn a_flux_pin_unlike_the_installed_toolchains_rev_gets_one_bump_retargeted_as_it_moves() {
    let w = World::new();
    let app = w.checkout("app").await;
    let old = "d1df86961db05fbba7f7c57e2f55e4399adfbc56";
    let new = "6f28665babc3ee1b37868e40e410e635985060ba";
    let newer = "0123456789abcdef0123456789abcdef01234567";
    pin_flux(&w, &app, old);
    // No toolchain installed: nothing to follow.
    assert!(w.tick().await.bumped.is_empty(), "no flux-toolchain");

    toolchain(&w, "2026.11.29", old);
    assert!(w.tick().await.bumped.is_empty(), "pinned at the toolchain's rev");

    // The toolchain moves: the tick that sees it files one bump.
    toolchain(&w, "2026.12.06", new);
    let t = w.tick().await;
    assert_eq!(t.bumped.len(), 1, "{:?}", t.bumped);
    let issue = &t.bumped[0];
    assert_eq!(issue["checkout"], "app");
    assert_eq!(issue["title"], "Bump Flux to 6f28665, the rev flux-toolchain 2026.12.06 is built from");
    let body = issue["body"].as_str().unwrap();
    assert!(body.contains(old) && body.contains(&format!("rev = \"{new}\"")), "{body}");
    let number = issue["number"].as_u64().unwrap();
    assert!(w.tick().await.bumped.is_empty(), "one is open");

    // It moves again before the bump lands: the open bump is retargeted, not doubled.
    toolchain(&w, "2026.12.07", newer);
    let t = w.tick().await;
    assert_eq!(t.bumped.len(), 1, "{:?}", t.bumped);
    assert_eq!(t.bumped[0]["number"].as_u64(), Some(number), "{:?}", t.bumped);
    assert_eq!(t.bumped[0]["title"], "Bump Flux to 0123456, the rev flux-toolchain 2026.12.07 is built from");
    assert!(t.bumped[0]["body"].as_str().unwrap().contains(newer), "{:?}", t.bumped);
    assert!(w.tick().await.bumped.is_empty(), "retargeted once");
    let open = w.app.issue_list(Some("app"), false).await.unwrap();
    assert_eq!(open.as_array().unwrap().len(), 1, "{open}");

    // Bumped, and closed: the pin at the toolchain's rev gets none.
    pin_flux(&w, &app, newer);
    w.app.issue_close("app", number, "bumped").await.unwrap();
    assert!(w.tick().await.bumped.is_empty(), "pinned at the toolchain's rev");
}

#[test]
fn a_toolchain_is_read_only_at_a_full_lowercase_commit() {
    use factorium_domain::bump::Toolchain;
    let read = |rev: &str| Toolchain::read("2026.12.06", &format!("{{\"flux\": \"{rev}\"}}"));
    let full = "6f28665babc3ee1b37868e40e410e635985060ba";
    assert_eq!(read(full), Some(Toolchain { version: "2026.12.06".into(), rev: full.into() }));
    assert_eq!(read("6f28665"), None, "a short commit");
    assert_eq!(read(&full.to_uppercase()), None, "uppercase hex");
    assert_eq!(read(&full.replace('a', "g")), None, "not hex");
}

/// The `git remote get-url origin` the host's git runs while `f` runs, as
/// git's own trace2 counts them: the host's home config names the trace.
async fn origins_read<F: std::future::Future>(w: &World, f: F) -> usize {
    let (config, trace) = (w.dir.join("home/.gitconfig"), w.dir.join("trace2.log"));
    let kept = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{kept}[trace2]\n\tnormalTarget = {}\n", trace.display())).unwrap();
    f.await;
    std::fs::write(&config, kept).unwrap();
    let said = std::fs::read_to_string(&trace).unwrap_or_default();
    let _ = std::fs::remove_file(&trace);
    said.lines().filter(|l| l.contains(" start ") && l.ends_with(" remote get-url origin")).count()
}

#[tokio::test]
async fn a_pass_reads_each_checkouts_origin_at_most_once_however_many_pin() {
    let w = World::new();
    let names = ["a", "b", "c", "d"];
    let mut paths = Vec::new();
    for n in names {
        paths.push(w.checkout(n).await);
    }
    // Each pins by rev, none of them another checkout: every pair is looked at, none matches.
    for p in &paths {
        pin(&w, p, "https://example.com/none", "0123abc");
    }
    w.tick().await;
    let read = origins_read(&w, async { assert!(w.tick().await.bumped.is_empty()) }).await;
    let pairs = names.len() * (names.len() - 1);
    assert!(read <= names.len(), "{read} origins read for {} checkouts ({pairs} pairs)", names.len());
}
