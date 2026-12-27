//! A line's promotion gate and cut run beside the daemon's ticks
//! (factorium#216): while one runs, workers start and are watched, and the
//! tick after its steps end records how it ended. A checkout's landing,
//! promotion and cut run apart (docs/adr/0018-a-checkout-s-moves-run-apart.md): its workers
//! land while its promotion's gate or its cut runs, no second promotion or cut starts beside the
//! first, and its landings stack (docs/adr/0019-stacked-landing-gates.md).

use factorium_host::fork::Alone as _;
use std::path::{Path, PathBuf};

use serde_json::Value;

use factorium::Tick;
use factorium::host::Clock;

use crate::fixture::{LOOK, STUCK, WorkerCommands, World, installing, link_bin, until_file, worker};

/// `web`, whose proving declares `toml` (`{long}` a command that holds until
/// `dir/release`), and a kit; #1 done with a change. Answers #1's worker.
async fn declares(w: &World, dir: &Path, toml: &str) -> Value {
    w.checkout("web").await;
    w.kit().await;
    w.land_by_hand("web", "factorium.toml", &toml.replace("{long}", &w.holds(dir)));
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    w.tick_starts().await;
    let one = worker(&w.app).await;
    w.done(&one, "a", "x").await;
    one
}

/// The ticks that land #1: from the one after its fast gate, which runs beside
/// the ticks too, ended, until its push answered.
async fn lands_alone(w: &World) -> Tick {
    w.gated().await;
    w.until_landed().await
}

/// #1's landing, then the ticks to its promotion's slow gate, which holds in `dir`: they make its
/// work dir beside them first. Answers what the landing's did.
async fn lands_then_gates(w: &World, dir: &Path) -> Tick {
    let t = lands_alone(w).await;
    w.ticks_to(&dir.join("started")).await;
    t
}

/// The tick after a move's steps ended, which starts its finish beside the ticks (a push, a cut's
/// tag and install), and the one after that ended, which records it: what they did, as one. A
/// next move that holds in `next` until let end is not waited for: it starts only once the
/// tick recorded this one, which a loaded host's first tick may do as well.
async fn finished(w: &World, next: Option<&Path>) -> Tick {
    let mut t = w.tick_alone().await;
    let holds = async {
        let Some(next) = next else { return std::future::pending().await };
        while !next.join("started").exists() {
            tokio::time::sleep(LOOK).await;
        }
    };
    let ended = async {
        tokio::select! { () = w.app.held_ended() => {}, () = holds => {} }
    };
    tokio::time::timeout(STUCK, ended).await.expect("its finish ends");
    t.then(w.tick_fetched().await);
    t
}

/// While the move's `{long}` holds, issue #2 becomes ready: the next tick
/// starts its worker, and three more ticks find the move running on, its
/// end, `kind`, not recorded.
async fn starts_while_it_runs(w: &World, dir: &Path, kind: &str) {
    until_file(&dir.join("started")).await;
    assert!(w.app.moves_run(), "the move runs beside the ticks");
    assert_eq!(w.recorded(kind), 0);
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    let t = w.tick_starts().await;
    let started = t.started.expect("the worker starts on the next tick, before the move ends");
    assert_eq!(started["issue"], "web#2", "{started}");
    for _ in 0..3 {
        w.advance(1);
        let t = w.tick_alone().await;
        assert!(t.lines.is_empty(), "the move runs on: {:?}", t.lines);
    }
    assert!(w.app.moves_run() && !dir.join("release").exists());
    assert_eq!(w.recorded(kind), 0, "not before its steps end");
}

/// The move's `{long}`, holding in `dir`, let end, and the ticks after, which record it, `kind`,
/// once: what they said of the lines. A next move holding in `next` stays held.
async fn ends(w: &World, dir: &Path, kind: &str, next: Option<&Path>) -> Vec<Value> {
    assert_eq!(w.recorded(kind), 0, "not before its steps end");
    std::fs::write(dir.join("release"), "").unwrap();
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("its steps end");
    let t = finished(w, next).await;
    assert_eq!(w.recorded(kind), 1, "the ticks after its steps ended record it: {:?}", t.lines);
    t.lines
}

/// Ticks, a minute apart, until `there`, which `what` says: what they said of the lines.
async fn ticks_until(w: &World, what: &str, there: impl Fn() -> bool) -> Vec<Value> {
    let mut lines = Vec::new();
    tokio::time::timeout(STUCK, async {
        while !there() {
            w.advance(1);
            lines.extend(w.tick_alone().await.lines);
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}: {lines:?}"));
    lines
}

/// Issues `titles` of `web`, numbered from `first`, become ready, and ticks start a worker on
/// each; each commits and is done.
async fn done_while_it_runs(w: &World, first: u64, titles: &[&str]) {
    for t in titles {
        w.app.issue_add("web", t, "body", false, &[]).await.unwrap();
    }
    for _ in titles {
        assert!(w.tick_starts().await.started.is_some(), "a worker starts while the move runs");
    }
    for (n, t) in (first..).zip(titles) {
        w.done(&w.worker_on("web", n).await, t, "x").await;
    }
}

/// Ticks, each a minute on, until `n` landings of web landed: what each landed, in order. Each
/// landing's fast gate runs beside the ticks, and the next tick finishes it. Past [`STUCK`] it
/// fails saying what each tick did and the events since.
async fn land_while_it_runs(w: &World, n: usize) -> Vec<Value> {
    let (mut landed, said) = (Vec::new(), w.said());
    w.bounded_said(&format!("{n} landings while the move runs"), &said, async {
        while landed.len() < n {
            w.advance(1);
            landed.extend(w.tick_said(&said).await.landed.into_iter().filter(|l| l["landed"].is_string()));
            tokio::time::sleep(LOOK).await;
        }
    })
    .await;
    landed
}

/// What web asks of the heavy queue, waiting or running.
async fn queued_of_web(w: &World) -> Vec<String> {
    w.queued().await.into_iter().filter(|q| q.ends_with(" web")).collect()
}

/// Holds each tick that starts web's push of main until that push's `git` ended, as a loaded
/// host's tick may run on that long: the same tick then finds it ended, records the promotion
/// and starts the next, as 3 of 26 whole runs, 2-3 at once, did. `gates`: where each
/// promotion's slow gate wrote its work dir. That dir set aside, its push was started: the
/// next command submitted, on the tick's thread, waits for the push web's origin names
/// ([`push_of_main`]) to be gone.
fn push_ends_within_its_tick(w: &mut World, gates: &Path) {
    let pid = w.dir.join("push-of-main");
    let hook = w.dir.join("remotes/web.git/hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, push_of_main(&pid)).unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let gates = gates.to_path_buf();
    let pushed = std::sync::Mutex::new(0);
    let tick = std::thread::current().id();
    w.app.on_submit(move || {
        let gates = std::fs::read_to_string(&gates).unwrap_or_default();
        let mut pushed = pushed.lock().unwrap();
        let next = gates.lines().nth(*pushed).filter(|d| !Path::new(d).exists());
        if std::thread::current().id() == tick && next.is_some() {
            let start = std::time::Instant::now();
            // A look, then a sleep: a spin's looks grow with how long a loaded host holds the push.
            let within = || {
                assert!(start.elapsed() < STUCK, "the push of main is named and ends");
                std::thread::sleep(LOOK);
            };
            let push = loop {
                match std::fs::read_to_string(&pid) {
                    Ok(p) => break p,
                    Err(_) => within(),
                }
            };
            while pushes(&push) {
                within();
            }
            std::fs::remove_file(&pid).unwrap();
            *pushed += 1;
        }
    });
}

/// Whether the push `named` (its pid and the commit it gives main, as [`push_of_main`] writes
/// them) runs: the process of that pid pushing that commit, not any process of that pid, which a
/// busy host may give another once the push exited.
fn pushes(named: &str) -> bool {
    let Some((pid, new)) = named.trim().split_once(' ') else { return false };
    let ps = std::process::Command::new("ps").args(["-p", pid, "-o", "args="]).output_alone().unwrap();
    String::from_utf8_lossy(&ps.stdout).contains(&format!("{new}:refs/heads/main"))
}

/// A `pre-receive` hook writing to `pid` the pid of the `git push` that updates main, the one
/// whose command line pushes the commit main is to take, then that commit.
fn push_of_main(pid: &Path) -> String {
    let pid = pid.display();
    format!(
        "#!/bin/sh\nnew=$(grep ' refs/heads/main$' | cut -d' ' -f2)\n[ -n \"$new\" ] || exit 0\n\
         ps -axo pid=,args= | grep -F -- 'push --quiet' | grep -F \"$new:refs/heads/main\" | \
         awk -v new=\"$new\" '{{print $1, new; exit}}' > {pid}.new\nmv {pid}.new {pid}\n"
    )
}

#[tokio::test]
async fn while_a_promotions_slow_gate_runs_a_worker_starts_and_lands_and_the_base_moves_to_the_tip_it_read() {
    promotes_beside_the_ticks(false).await;
}

/// As a loaded host may: the tick that starts the promotion's push records it and starts the
/// next one's.
#[tokio::test]
async fn while_a_promotions_slow_gate_runs_and_the_tick_that_pushes_it_records_it_the_base_moves_to_the_tip_it_read() {
    promotes_beside_the_ticks(true).await;
}

/// A worker starts and lands while a promotion's slow gate runs, and the base moves to the tip
/// it read; `pushed_within`: its push ends within the tick that starts it
/// ([`push_ends_within_its_tick`]).
async fn promotes_beside_the_ticks(pushed_within: bool) {
    let mut w = World::new();
    let (dir, g, gates) = (w.dir.join("long"), w.dir.join("gate"), w.dir.join("gates"));
    // #2's promotion holds in its own `g`, so the ticks that record #1's cannot also end it.
    let slow = format!("pwd >> {}; if test -e b; then {}; else {{long}}; fi", gates.display(), w.holds(&g));
    declares(&w, &dir, &format!("[gate]\nfast = \"true\"\nslow = \"{slow}\"\n")).await;
    let main = w.remote_tip("web", "main");
    let t = lands_then_gates(&w, &dir).await;
    let read = t.landed[0]["commit"].as_str().expect("#1 lands").to_string();
    assert_ne!(main, read);
    assert!(t.lines.is_empty(), "the slow gate runs on: {:?}", t.lines);
    starts_while_it_runs(&w, &dir, "Promoted").await;
    w.done(&w.worker_on("web", 2).await, "b", "x").await;
    let landed = land_while_it_runs(&w, 1).await;
    assert_eq!(landed[0]["landed"], "web#2", "#2 lands while the slow gate of #1's tip runs");
    let two = landed[0]["commit"].as_str().unwrap().to_string();
    assert_eq!(w.remote_tip("web", "proving"), two);
    assert_eq!(w.remote_tip("web", "main"), main, "the base waits for the slow gate");
    assert_eq!(queued_of_web(&w).await, ["slow gate of web"], "no second promotion of web starts beside it");
    if pushed_within {
        push_ends_within_its_tick(&mut w, &gates);
    }
    let lines = ends(&w, &dir, "Promoted", Some(&g)).await;
    assert!(lines.iter().any(|l| l["promoted"] == "web" && l["tip"] == read.as_str()), "{lines:?}");
    w.ticks_to(&g.join("started")).await;
    assert_eq!(queued_of_web(&w).await, ["slow gate of web"], "the next one's gate follows it");
    assert_eq!(w.remote_tip("web", "main"), read, "the base moves to the tip it read, not past it");
    std::fs::write(g.join("release"), "").unwrap();
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web" && l["tip"] == two.as_str()), "then #2's: {:?}", t.lines);
    assert!(!w.app.moves_run(), "no move runs on");
}

/// A daemon that stops while a promotion's slow gate runs ends that gate's heavy turn: nothing of
/// web stays queued and no move runs on.
#[tokio::test]
async fn a_daemon_stopping_while_a_promotions_slow_gate_runs_ends_its_turn() {
    let w = World::new();
    let dir = w.dir.join("long");
    declares(&w, &dir, "[gate]\nfast = \"true\"\nslow = \"{long}\"\n").await;
    lands_then_gates(&w, &dir).await;
    assert_eq!(queued_of_web(&w).await, ["slow gate of web"]);
    // Stopped before its first tick: it only ends what runs.
    let stop = std::sync::atomic::AtomicBool::new(true);
    let ran = tokio::time::timeout(STUCK, w.app.run(&stop, None)).await.expect("it stops");
    assert_eq!(ran.unwrap()["ticks"], 0);
    assert!(queued_of_web(&w).await.is_empty(), "the slow gate's turn ended");
    assert!(!w.app.moves_run(), "no move runs on");
}

/// The cut holds its lock from its steps' start to its end: a promotion whose slow gate starts
/// and ends meanwhile leaves it the lock, and both are made.
#[tokio::test]
async fn while_a_cut_runs_a_worker_starts_two_land_and_their_promotion_is_made_and_is_cut_next() {
    let w = World::new();
    let (dir, g) = (w.dir.join("long"), w.dir.join("gate"));
    // Only a promotion past #1's holds in its slow gate: #1's passes at once, and is cut.
    let slow = format!("if test -e b || test -e c; then {}; fi", w.holds(&g));
    declares(&w, &dir, &format!("[gate]\nfast = \"true\"\nslow = \"{slow}\"\n\n[cut]\nsteps = [\"{{long}}\"]\n")).await;
    let mut t = lands_alone(&w).await;
    t.then(w.ticks_to(&dir.join("started")).await);
    assert_eq!(t.landed[0]["landed"], "web#1", "{t:?}");
    let one = t.landed[0]["commit"].as_str().expect("#1 lands").to_string();
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "{:?}", t.lines);
    assert!(!t.lines.iter().any(|l| l["cut"] == "web"), "it runs on: {:?}", t.lines);
    starts_while_it_runs(&w, &dir, "CutMade").await;
    done_while_it_runs(&w, 3, &["c"]).await;
    w.done(&w.worker_on("web", 2).await, "b", "x").await;
    let landed = land_while_it_runs(&w, 2).await;
    let mut issues: Vec<_> = landed.iter().map(|l| l["landed"].as_str().unwrap()).collect();
    issues.sort();
    assert_eq!(issues, ["web#2", "web#3"], "both land while the cut runs");
    let last = landed[1]["commit"].as_str().unwrap().to_string();
    tick_until(&w, &g.join("started")).await;
    let mut both = queued_of_web(&w).await;
    both.sort();
    assert_eq!(both, ["cut of web", "slow gate of web"], "each runs beside the other");
    std::fs::write(g.join("release"), "").unwrap();
    ticks_until(&w, "both are promoted while the cut runs", || w.remote_tip("web", "main") == last).await;
    assert!(w.app.moves_run() && !dir.join("release").exists(), "the cut runs on");
    assert_eq!(queued_of_web(&w).await, ["cut of web"], "no second cut of web starts beside it");
    let lines = ends(&w, &dir, "CutMade", None).await;
    let cut = lines.iter().find(|l| l["cut"] == "web").unwrap_or_else(|| panic!("the cut: {lines:?}"));
    assert_eq!((&cut["version"], &cut["commit"]), (&"v0.1.0".into(), &one.as_str().into()), "of the base it read");
    assert!(cut["failed"].is_null(), "{cut}");
    assert!(w.git(&w.dir.join("remotes/web.git"), &["rev-parse", "v0.1.0"]).is_ok(), "tagged");
    // The fetch that tick collected began while the cut ran, maybe before it pushed its tag.
    assert!(!w.app.moves_run(), "the next cut waits for a fetch begun after this one");
    let t = w.tick().await;
    let next = t.lines.iter().find(|l| l["cut"] == "web").unwrap_or_else(|| panic!("owed a cut: {:?}", t.lines));
    assert_eq!((&next["version"], &next["commit"]), (&"v0.1.1".into(), &last.as_str().into()), "{next}");
    assert!(!w.app.moves_run(), "no move runs on");
}

#[tokio::test]
async fn while_a_landing_runs_beside_the_ticks_the_next_of_its_checkout_stacks_on_it_and_another_checkouts_lands() {
    let w = World::new();
    let dir = w.dir.join("long");
    declares(&w, &dir, "[gate]\nfast = \"{long}\"\n").await;
    w.tick_stacked().await;
    until_file(&dir.join("started")).await;
    done_while_it_runs(&w, 2, &["b"]).await;
    w.advance(1);
    w.tick_stacked().await;
    // Another checkout's worker starts, and is done while web's landing runs.
    w.checkout("api").await;
    w.app.issue_add("api", "a", "body", false, &[]).await.unwrap();
    assert!(w.tick_starts().await.started.is_some());
    w.done(&w.worker_on("api", 1).await, "a", "x").await;
    let mut landed = Vec::new();
    tokio::time::timeout(STUCK, async {
        while landed.is_empty() {
            w.advance(1);
            landed.extend(w.tick_alone().await.landed);
            assert_eq!(queued_of_web(&w).await, ["fast gate of web"; 2], "#2 stacked on #1, its gate asked");
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .expect("api lands");
    assert_eq!(landed[0]["landed"], "api#1", "api's line moves beside web's landing: {landed:?}");
    std::fs::write(dir.join("release"), "").unwrap();
    let issues: Vec<_> =
        land_while_it_runs(&w, 2).await.iter().map(|l| l["landed"].as_str().unwrap().to_string()).collect();
    assert_eq!(issues, ["web#1", "web#2"], "then each of web, in its order");
}

/// Homebrew has `web` 0.0.9 installed, its keg's one program `tool`, linked on PATH.
fn links_tool(w: &World) {
    let bin = w.dir.join("brew/Cellar/web/0.0.9/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("tool"), "#!/bin/sh\n").unwrap();
    let opt = w.dir.join("brew/opt/web");
    std::fs::create_dir_all(opt.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(bin.parent().unwrap(), &opt).unwrap();
    link_bin(&w.dir, "web", w.clock.now());
    w.host.programs.brew.lock().unwrap().installed.insert("web".into(), "0.0.9".into());
}

/// A gate step that, in a tree holding `b`, the first time holds (in `g`) until the cut's install
/// releases it, then is red, saying what the shell command `says` prints; else passes. Each run
/// in such a tree is logged in `g/runs`.
fn red_once(w: &World, g: &Path, says: &str) -> String {
    let (hold, d) = (w.holds(g), g.display());
    format!(
        "if test -e b; then echo run >> {d}/runs; fi; if test -e b && ! test -e {d}/rerun; then touch {d}/rerun; \
         ({hold}); {says}; exit 1; fi"
    )
}

/// Says `program` is not found, as a gate's shell does.
fn not_found(program: &str) -> String {
    format!("echo './gate.sh: line 74: {program}: command not found'")
}

/// What `slimfit check` says of a failing test: the log's path alone, `line`, the test's own
/// words, only in that log.
fn logs(line: &str) -> String {
    let log = ".slimfit/out/rust/test.log";
    format!(
        "mkdir -p .slimfit/out/rust; echo '{line}' > {log}; \
         echo 'slimfit: test command exited exit status: 100; log' $PWD/{log}"
    )
}

/// #2's landing gate, `fast`, holding in `g`, is released as the cut of #1 installs `tool`.
async fn gated_as_tool_installs(w: &World, g: &Path, fast: &str) {
    links_tool(w);
    let dir = w.dir.join("long");
    let toml = format!("[gate]\nfast = \"{fast}\"\n\n[cut]\nsteps = [\"{{long}}\"]\nformula = \"web\"\n");
    declares(w, &dir, &toml).await;
    assert_eq!(lands_alone(w).await.landed[0]["landed"], "web#1");
    w.ticks_to(&dir.join("started")).await;
    done_while_it_runs(w, 2, &["b"]).await;
    w.advance(1);
    assert!(w.tick_stacked().await.landed.is_empty(), "#2's gate runs beside the ticks");
    until_file(&g.join("started")).await;
    installs_under(w, &dir, g).await;
}

/// Ticks, a minute apart, until `path` is there.
async fn tick_until(w: &World, path: &Path) {
    ticks_until(w, &format!("{} is there", path.display()), || path.exists()).await;
}

/// How many times the gate logging in `g` ran.
fn runs(g: &Path) -> usize {
    std::fs::read_to_string(g.join("runs")).unwrap().lines().count()
}

/// The cut's install, once it starts, releases the gate holding in `g`; the cut's steps, held
/// in `dir`, are released, and ticks run until it installs.
async fn installs_under(w: &World, dir: &Path, g: &Path) {
    let release = g.join("release");
    let touch = release.clone();
    w.host.programs.brew.lock().unwrap().during = Some(Box::new(move || std::fs::write(touch, "").unwrap()));
    std::fs::write(dir.join("release"), "").unwrap();
    tick_until(w, &release).await;
}

/// Homebrew unlinks a formula's keg before it links the new one: a landing's gate that runs
/// the formula's program in that moment finds it missing. Its red, on `tool: command not found`
/// while the cut installed `tool`, is the install's, not the change's: the gate runs again, and
/// the worker is never told red. So too when only the test log its output names says it.
#[tokio::test]
async fn a_gate_red_on_a_program_a_cut_installed_as_it_ran_runs_again_and_its_worker_is_not_told_red() {
    for says in [not_found("tool"), logs("sh: tool: command not found")] {
        let w = World::new();
        let g = w.dir.join("gate");
        gated_as_tool_installs(&w, &g, &red_once(&w, &g, &says)).await;
        let landed = land_while_it_runs(&w, 1).await;
        assert_eq!(landed[0]["landed"], "web#2", "{says}: {landed:?}");
        assert_eq!(runs(&g), 2, "{says}: its gate ran again");
        assert_eq!(w.recorded("LayerRed"), 0, "{says}: its worker is never told red");
    }
}

/// A test that fails for another reason as a cut installs `tool` is its tree's red, told its
/// worker: its log says `tool` is there, and a source file the output names, which says it is
/// not found, is no log.
#[tokio::test]
async fn a_gate_red_on_a_test_failing_for_another_reason_as_a_cut_installs_is_red() {
    let w = World::new();
    let g = w.dir.join("gate");
    let source = "echo 'tool: command not found' > a.rs; echo 'failed in' $PWD/a.rs";
    let says = format!("{}; {source}", logs("assertion failed: tool answered 2"));
    gated_as_tool_installs(&w, &g, &red_once(&w, &g, &says)).await;
    ticks_until(&w, "its worker is told red", || w.recorded("LayerRed") == 1).await;
    assert_eq!(runs(&g), 1, "its gate ran once");
}

/// A gate's red on a program not found is its tree's, not run again and told its worker, when no
/// install of that program ran as it did: red on `other` as a cut installs `tool`; then, its
/// worker done again once that install ended, red on `tool`.
#[tokio::test]
async fn a_gate_red_on_a_program_no_cut_installed_as_it_ran_is_red_though_one_installed_another_or_before() {
    let w = World::new();
    let g = w.dir.join("gate");
    let d = g.display();
    let fast = format!(
        "{}; if test -e b && ! test -e {d}/again; then touch {d}/again; {}; exit 127; fi",
        red_once(&w, &g, &not_found("other")),
        not_found("tool")
    );
    gated_as_tool_installs(&w, &g, &fast).await;
    ticks_until(&w, "red on `other`, its worker is told red", || w.recorded("LayerRed") == 1).await;
    assert_eq!(runs(&g), 1, "red on `other`, its gate ran once");

    ticks_until(&w, "the cut, its install ended, is made", || w.recorded("CutMade") == 1).await;
    w.advance(1);
    w.done(&w.worker_on("web", 2).await, "fix", "x").await;
    ticks_until(&w, "red on `tool` after its install, its worker is told red", || w.recorded("LayerRed") == 2).await;
    assert_eq!(runs(&g), 2, "red on `tool` after its install, its gate ran once more");
}

/// #2's promotion gate, holding in `g`, as the cut of #1 runs its steps, held in `dir`: `tool`
/// installed, the gate, once released, red on it as [`red_once`] has it. Answers #2's tip.
async fn promotes_as_a_cut_runs(w: &World, dir: &Path, g: &Path) -> String {
    links_tool(w);
    let slow = red_once(w, g, &not_found("tool"));
    let toml =
        format!("[gate]\nfast = \"true\"\nslow = \"{slow}\"\n\n[cut]\nsteps = [\"{{long}}\"]\nformula = \"web\"\n");
    declares(w, dir, &toml).await;
    assert_eq!(lands_alone(w).await.landed[0]["landed"], "web#1");
    tick_until(w, &dir.join("started")).await;
    done_while_it_runs(w, 2, &["b"]).await;
    let two = land_while_it_runs(w, 1).await[0]["commit"].as_str().expect("#2 lands").to_string();
    tick_until(w, &g.join("started")).await;
    two
}

/// The same for a promotion's slow gate: not recorded red, it is gated again and the base moves.
#[tokio::test]
async fn a_promotions_gate_red_on_a_program_a_cut_installed_as_it_ran_runs_again_and_promotes() {
    let w = World::new();
    let (dir, g) = (w.dir.join("long"), w.dir.join("gate"));
    let two = promotes_as_a_cut_runs(&w, &dir, &g).await;
    installs_under(&w, &dir, &g).await;
    let lines = ticks_until(&w, "#2's tip is promoted", || w.remote_tip("web", "main") == two).await;
    assert!(lines.iter().all(|l| l["red"].is_null()), "never recorded red: {lines:?}");
    assert_eq!(runs(&g), 2, "its gate ran again");
}

/// A cut's steps publish its formula before they end, so another brew (a worker's, a role's) may
/// install it while the cut still runs, factorium's own install not begun. A promotion's gate red
/// on the program missing then is that install's too, whether it has ended as the red is judged
/// or still runs: its link gone, the formula's lock held.
#[tokio::test]
async fn a_promotions_gate_red_on_a_program_another_brew_installed_as_it_ran_runs_again_and_promotes() {
    for ends_first in [true, false] {
        let w = World::new();
        let (dir, g) = (w.dir.join("long"), w.dir.join("gate"));
        let two = promotes_as_a_cut_runs(&w, &dir, &g).await;
        let lock = installing(&w.dir, "web");
        std::fs::remove_file(w.dir.join("brew/bin/tool")).unwrap();
        let installed = || {
            link_bin(&w.dir, "web", w.clock.now());
            lock.unlock().unwrap();
        };
        if ends_first {
            installed();
        }
        std::fs::write(g.join("release"), "").unwrap();
        let judged = || runs(&g) == 2 || w.recorded("PromotionRed") == 1;
        ticks_until(&w, "its red is judged", judged).await;
        assert_eq!(w.recorded("PromotionRed"), 0, "never recorded red, the install ended first: {ends_first}");
        if !ends_first {
            installed();
        }
        ticks_until(&w, "#2's tip is promoted", || w.remote_tip("web", "main") == two).await;
        assert_eq!(runs(&g), 2, "its gate ran again");
        std::fs::write(dir.join("release"), "").unwrap();
        ticks_until(&w, "the cut is made", || w.recorded("CutMade") >= 1).await;
    }
}

/// A promotion's gate red on a program whose link is gone, no brew installing it, is recorded red.
#[tokio::test]
async fn a_promotions_gate_red_on_a_program_unlinked_that_nobody_installs_is_red() {
    let w = World::new();
    let (dir, g) = (w.dir.join("long"), w.dir.join("gate"));
    promotes_as_a_cut_runs(&w, &dir, &g).await;
    std::fs::remove_file(w.dir.join("brew/bin/tool")).unwrap();
    std::fs::write(g.join("release"), "").unwrap();
    ticks_until(&w, "its red is recorded", || w.recorded("PromotionRed") == 1).await;
    assert_eq!(runs(&g), 1, "its gate ran once");
    std::fs::write(dir.join("release"), "").unwrap();
    ticks_until(&w, "the cut is made", || w.recorded("CutMade") >= 1).await;
}

/// A move of `web`, `kind`, whose work dir cannot be made fails each try: doctor names it. Once
/// it can be made, its next try runs `{long}` beside the ticks, its outcome not known yet, and
/// doctor names the failure on until it ends, recorded as `recorded`.
async fn named_until_its_next_try_ends(toml: &str, kind: &str, recorded: &str) {
    let w = World::new();
    let dir = w.dir.join("long");
    declares(&w, &dir, toml).await;
    let taken = w.names_taken(&format!("{kind}-web"));
    lands_alone(&w).await;
    let what = async || w.finding("failing:web").await.map(|f| f["what"].as_str().unwrap().to_string());
    let named = |what: &Option<String>| what.as_deref().is_some_and(|s| s.contains(&format!("{kind}: backend")));
    crate::fixture::bounded("doctor naming that its work dir cannot be made", async {
        while !named(&what().await) {
            w.advance(1);
            w.tick_alone().await;
            w.app.held_ended().await;
        }
    })
    .await;
    std::fs::remove_dir_all(&taken).unwrap();
    w.ticks_to(&dir.join("started")).await;
    for _ in 0..2 {
        w.advance(1);
        w.tick_alone().await;
        assert!(named(&what().await), "its next try runs on: {:?}", what().await);
    }
    ends(&w, &dir, recorded, None).await;
    assert_eq!(what().await, None, "it ended");
}

#[tokio::test]
async fn a_promotion_that_failed_is_named_until_its_next_try_running_beside_the_ticks_ends() {
    named_until_its_next_try_ends("[gate]\nfast = \"true\"\nslow = \"{long}\"\n", "promotion", "Promoted").await;
}

#[tokio::test]
async fn a_cut_that_failed_is_named_until_its_next_try_running_beside_the_ticks_ends() {
    let toml = "[gate]\nfast = \"true\"\nslow = \"true\"\n\n[cut]\nsteps = [\"{long}\"]\n";
    named_until_its_next_try_ends(toml, "cut", "CutMade").await;
}

/// A swap to a newer binary Homebrew links, held by a line move beside the ticks, is bounded:
/// doctor names it held, with both versions and what holds it; held past
/// `swap_hold_max`, no new move starts (a landing that asks meanwhile is not stacked), the
/// running promotion ends and is recorded, and the next ticks swap.
#[tokio::test]
async fn a_swap_held_by_line_moves_past_its_bound_starts_no_new_move_and_swaps_once_the_running_ones_end() {
    let w = World::new();
    let link = w.running_as(&w.app, "factorium");
    w.app.settings_set(Some("swap_hold_max"), Some(60)).await.unwrap();
    let (dir, g) = (w.dir.join("long"), w.dir.join("gate"));
    // #2's landing gate holds in `g`: stacked, it would hold the swap on.
    let fast = format!("if test -e b; then {}; fi", w.holds(&g));
    declares(&w, &dir, &format!("[gate]\nfast = \"{fast}\"\nslow = \"{{long}}\"\n")).await;
    lands_then_gates(&w, &dir).await;
    w.links_newer("factorium", crate::fixture::OPENS);
    let held = tokio::time::timeout(STUCK, async {
        loop {
            assert_eq!(w.tick_alone().await.restart, None, "the promotion runs: the swap waits");
            if let Some(f) = w.finding("daemon:swap-held:0.1.0").await {
                return f;
            }
            tokio::time::sleep(LOOK).await;
        }
    })
    .await
    .expect("the proof ends, and doctor names the swap held");
    let what = held["what"].as_str().unwrap();
    assert!(what.contains("runs factorium 0.0.9 while Homebrew links 0.1.0"), "{what}");
    assert!(what.contains("waits for the promotion of web"), "{what}");
    assert_eq!(held["quiet"], true, "under twice the bound, no watch round: {held}");
    // Past the bound: the daemon drains.
    w.advance(2);
    assert_eq!(w.tick_alone().await.restart, None);
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    assert!(w.tick_starts().await.started.is_some(), "a worker still starts");
    w.done(&w.worker_on("web", 2).await, "b", "x").await;
    for _ in 0..3 {
        w.advance(1);
        assert_eq!(w.tick_alone().await.restart, None, "the promotion runs on");
    }
    assert!(!g.join("started").exists(), "#2's landing is not stacked while the swap drains");
    let doctor = w.doctor().await;
    let row = &doctor["landing"][0];
    assert_eq!(row["stack"], Value::Null, "{row}");
    let held = row["held"].as_str().unwrap_or_default();
    assert!(held.contains("the daemon drains for its swap to factorium 0.1.0"), "doctor names the hold: {row}");
    assert_eq!(queued_of_web(&w).await, ["slow gate of web"], "no move starts beside the promotion");
    assert_eq!(w.recorded("Promoted"), 0, "the promotion is not cut off");
    std::fs::write(dir.join("release"), "").unwrap();
    tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("its steps end");
    let swapped = tokio::time::timeout(STUCK, async {
        loop {
            if let Some(restart) = w.tick_alone().await.restart {
                return restart;
            }
            tokio::time::timeout(STUCK, w.app.held_ended()).await.expect("its finish ends");
        }
    })
    .await
    .expect("once the promotion ended, the daemon swaps");
    assert_eq!(swapped, link.to_string_lossy(), "to the binary Homebrew links");
    assert_eq!(w.recorded("Promoted"), 1, "the promotion ended and was recorded before the swap");
    assert!(!g.join("started").exists(), "no landing started meanwhile");
}

/// A swap held past `swap_hold_max` by the steps of a cut with no `wait` (on 2026-12-14, cuts waited on GitHub's macOS
/// runners for 20 min and more) does not hold the landings: they stack and land on, as the swap
/// cannot come before the cut ends anyway. Once the cut ended, the daemon swaps.
#[tokio::test]
async fn a_swap_held_by_a_cut_past_its_bound_still_stacks_landings() {
    let w = World::new();
    let link = w.running_as(&w.app, "factorium");
    w.app.settings_set(Some("swap_hold_max"), Some(60)).await.unwrap();
    let dir = w.dir.join("long");
    declares(&w, &dir, "[gate]\nfast = \"true\"\nslow = \"true\"\n\n[cut]\nsteps = [\"{long}\"]\n").await;
    lands_alone(&w).await;
    w.ticks_to(&dir.join("started")).await;
    w.links_newer("factorium", crate::fixture::OPENS);
    let what = w.swap_held("0.1.0").await;
    assert!(what.contains("the cut of web"), "{what}");
    // Past the bound: the daemon drains, but the cut holds the swap.
    w.advance(2);
    assert_eq!(w.tick_alone().await.restart, None);
    done_while_it_runs(&w, 2, &["b"]).await;
    let landed = land_while_it_runs(&w, 1).await;
    assert_eq!(landed[0]["landed"], "web#2", "a landing stacks and lands while the cut holds the swap");
    let doctor = w.doctor().await;
    assert!(doctor["landing"].as_array().unwrap().iter().all(|l| l.get("held").is_none()), "{doctor}");
    assert_eq!(w.recorded("CutMade"), 0, "the cut runs on");
    // web#2's promotion falls due, and the drain starts none.
    w.advance(61);
    let overdue = w.finding("unpromoted:web").await.expect("past the promotion bound");
    assert_eq!(overdue["quiet"], true, "no watch round: {overdue}");
    assert!(overdue["what"].as_str().unwrap().contains("by the cut of web"), "{overdue}");
    std::fs::write(dir.join("release"), "").unwrap();
    let swapped = crate::fixture::bounded("once the cut ended, the daemon swaps", async {
        loop {
            crate::fixture::bounded("its finish ends", w.app.held_ended()).await;
            if let Some(restart) = w.tick_alone().await.restart {
                return restart;
            }
        }
    })
    .await;
    assert_eq!(swapped, link.to_string_lossy(), "to the binary Homebrew links");
}

/// A world whose swap to 0.1.0 is held past twice `swap_hold_max` by #1's landing gate, which
/// ends once `dir/release` is there: the daemon drains, and #2 is done and not stacked.
async fn drains_for_a_swap() -> (World, PathBuf, PathBuf) {
    let w = World::new();
    let link = w.running_as(&w.app, "factorium");
    w.app.settings_set(Some("swap_hold_max"), Some(60)).await.unwrap();
    let dir = w.dir.join("gate");
    declares(&w, &dir, "[gate]\nfast = \"{long}\"\n").await;
    w.tick_stacked().await;
    until_file(&dir.join("started")).await;
    w.links_newer("factorium", crate::fixture::OPENS);
    w.swap_held("0.1.0").await;
    let first = "daemon:swap-held:0.1.0";
    w.clock.advance(119_999);
    assert_eq!(w.finding(first).await.unwrap()["quiet"], true);
    w.clock.advance(1);
    assert_eq!(w.tick_alone().await.restart, None);
    assert!(w.finding(first).await.unwrap().get("quiet").is_none(), "twice the bound");
    done_while_it_runs(&w, 2, &["b"]).await;
    w.tick_stacked().await;
    assert!(!holds_by(&w, "0.1.0").await.contains("web#2"), "#2 is not stacked");
    (w, dir, link)
}

/// What doctor says of the held swap to `version`.
async fn holds_by(w: &World, version: &str) -> String {
    let held = w.finding(&format!("daemon:swap-held:{version}")).await.expect("the swap is held");
    held["what"].as_str().unwrap().to_string()
}

/// A newer version linked while the swap to a first is held past its bound (on 2026-12-15 two
/// hosts cut factorium six times in five hours) ends neither the hold's count nor the drain, its
/// proof running or ended: no landing is stacked, and the daemon swaps to it once the gate ended.
#[tokio::test]
async fn a_newer_version_linked_while_the_daemon_drains_for_a_swap_does_not_start_its_hold_over() {
    let (w, dir, link) = drains_for_a_swap().await;
    let proof = w.dir.join("proof");
    let proves = format!("#!/bin/sh\n({}) && echo '{{\"findings\": []}}'\n", w.holds(&proof));
    w.links_version("factorium", "0.1.1", &proves);
    assert_eq!(w.tick_alone().await.restart, None);
    until_file(&proof.join("started")).await;
    w.tick_stacked().await;
    let what = holds_by(&w, "0.1.0").await;
    assert!(what.contains("the landing gate of web#1"), "{what}");
    assert!(what.contains("the proof of the version linked since"), "{what}");
    assert!(!what.contains("web#2"), "it drains on while the newer one is proven: {what}");

    std::fs::write(proof.join("release"), "").unwrap();
    w.swap_held("0.1.1").await;
    w.tick_stacked().await;
    assert!(w.finding("daemon:swap-held:0.1.0").await.is_none(), "only the newest is named");
    let held = w.finding("daemon:swap-held:0.1.1").await.unwrap();
    assert!(held.get("quiet").is_none(), "held since the first newer version: {held}");
    let what = held["what"].as_str().unwrap();
    assert!(what.contains("the landing gate of web#1") && !what.contains("web#2"), "it drains on: {what}");

    // An empty orphan appears during the drain. The ticks that finish the landing
    // must leave it for the new daemon, even with time to scan and discard it.
    let repo = w.dir.join("repos/web");
    let orphan = factorium_host::Backend::new(&*w.host, factorium_host::DEFAULT_BACKEND)
        .worktree(&repo, "web-9-1", "factorium/web-9-1", &w.remote_tip("web", "proving"), "orphan")
        .unwrap();
    w.tick_alone().await;
    std::fs::write(dir.join("release"), "").unwrap();
    let swapped = crate::fixture::bounded("once the gate ended, the daemon swaps", async {
        loop {
            w.app.beside_ended().await;
            if let Some(restart) = w.tick_alone().await.restart {
                return restart;
            }
        }
    })
    .await;
    crate::fixture::bounded("work beside the last tick ending", w.app.beside_ended()).await;
    assert!(orphan.exists(), "no discard starts while draining");
    assert_eq!(swapped, link.to_string_lossy(), "to the binary Homebrew links");
    assert!(link.canonicalize().unwrap().to_string_lossy().contains("/0.1.1/"), "the newest");
}

/// No newer version linked any more ends the hold and the drain: landings stack again.
#[tokio::test]
async fn a_held_swap_ends_once_no_newer_version_is_linked() {
    let (w, dir, _) = drains_for_a_swap().await;
    w.links_version("factorium", "0.0.9", crate::fixture::OPENS);
    assert_eq!(w.tick_alone().await.restart, None);
    assert!(w.finding("daemon:swap-held:0.1.0").await.is_none());
    w.tick_stacked().await;
    let gates = queued_of_web(&w).await;
    let doctor = w.doctor().await;
    assert!(doctor["landing"].as_array().unwrap().iter().all(|l| l.get("held").is_none()), "{doctor}");
    assert_eq!(gates.len(), 2, "#2 is gated too: {gates:?}");
    std::fs::write(dir.join("release"), "").unwrap();
    crate::fixture::bounded("both gates end", w.app.held_ended()).await;
}

/// The landing gates web has in the heavy queue that wait: each one's id and place.
async fn gates_waiting(w: &World) -> Vec<(Value, Value)> {
    let waits = |e: &Value| e["what"] == "fast gate of web" && e["started_at"].is_null();
    w.heavy().await.into_iter().filter(waits).map(|e| (e["id"].clone(), e["queued_at"].clone())).collect()
}

/// Where `issue`'s landing is in its stack, as `doctor` says it.
fn stack_of<'a>(doctor: &'a Value, issue: &str) -> &'a Value {
    let row = doctor["landing"].as_array().unwrap().iter().find(|l| l["issue"] == issue);
    &row.unwrap_or_else(|| panic!("{issue} waits to land: {doctor}"))["stack"]
}

/// A swap held past `swap_hold_max` by a landing's gate, two more landings stacked on it whose
/// gates wait their turn (on 2026-12-16 a dozen such, started one after another, held a swap for
/// 52 min): neither starts though the host has room, a worker's command does, and the daemon
/// swaps once the one running ended. The new daemon finds both with their places and their
/// merges, gates each once, and puts each one's build cache back in the slot it came from.
#[tokio::test]
async fn landing_gates_queued_as_the_daemon_drains_wait_for_its_swap_and_start_after_it_in_their_places() {
    let w = World::new();
    let link = w.running_as(&w.app, "factorium");
    w.app.settings_set(Some("swap_hold_max"), Some(60)).await.unwrap();
    let (dir, ran) = (w.dir.join("gate"), w.dir.join("ran"));
    let fast = format!(
        "keep() {{ echo $1 >> {0}; mkdir -p target; touch target/$1; }}; \
         if test -e c; then keep c; elif test -e b; then keep b; else {{long}}; fi",
        ran.display()
    );
    declares(&w, &dir, &format!("[gate]\nfast = \"{fast}\"\n")).await;
    w.tick_stacked().await;
    until_file(&dir.join("started")).await;
    // No room beside #1's gate: those of #2 and #3 queue.
    w.host.reading.lock().unwrap().cpu_busy = 99;
    done_while_it_runs(&w, 2, &["b"]).await;
    w.advance(1);
    done_while_it_runs(&w, 3, &["c"]).await;
    w.tick_stacked().await;
    let queued = gates_waiting(&w).await;
    assert_eq!(queued.len(), 2, "both stacked, their gates wait");
    w.links_newer("factorium", crate::fixture::OPENS);
    w.swap_held("0.1.0").await;
    w.advance(2);
    assert_eq!(w.tick_alone().await.restart, None, "#1's gate runs: the swap waits");

    // Room again, as the daemon drains.
    w.host.reading.lock().unwrap().cpu_busy = 10;
    assert_eq!(w.tick_alone().await.restart, None);
    assert_eq!(gates_waiting(&w).await, queued, "neither starts");
    let doctor = w.doctor().await;
    for issue in ["web#2", "web#3"] {
        assert_eq!(
            stack_of(&doctor, issue)["gate"],
            "its gate waits for the daemon's swap to factorium 0.1.0",
            "{doctor}"
        );
    }
    let cli = w.run();
    let by_hand = crate::fixture::bounded("a command by hand", cli.worker_exclusive(None, &w.dir, "echo on")).await;
    assert_eq!(by_hand.unwrap()["ok"], true, "commands behind them go on");
    std::fs::write(dir.join("release"), "").unwrap();
    let mut landed = Vec::new();
    let swapped = crate::fixture::bounded("once #1's gate ended, the daemon swaps", async {
        loop {
            crate::fixture::bounded("what runs ends", w.app.held_ended()).await;
            let t = w.tick_alone().await;
            landed.extend(t.landed);
            if let Some(restart) = t.restart {
                return restart;
            }
        }
    })
    .await;
    assert_eq!(swapped, link.to_string_lossy(), "to the binary Homebrew links");
    assert_eq!(landed.iter().map(|l| &l["landed"]).collect::<Vec<_>>(), ["web#1"], "what ran landed");
    assert!(!ran.exists(), "no other gate started before the swap");

    // The swap: a new process, the same pid, none of the old one's memory.
    let new = w.run();
    new.daemon_start().await.unwrap();
    assert_eq!(gates_waiting(&w).await, queued, "both in their places");
    let after = w.doctor().await;
    for issue in ["web#2", "web#3"] {
        let (was, is) = (stack_of(&doctor, issue), stack_of(&after, issue));
        assert_eq!(is["merge"], was["merge"], "{issue} is stacked as it was: {after}");
    }
    let mut landed = Vec::new();
    crate::fixture::bounded("both land under the new daemon", async {
        while landed.len() < 2 {
            landed.extend(new.tick().await.unwrap().landed);
            crate::fixture::bounded("what runs ends", new.held_ended()).await;
        }
    })
    .await;
    assert_eq!(landed.iter().map(|l| &l["landed"]).collect::<Vec<_>>(), ["web#2", "web#3"]);
    let mut gated: Vec<_> = std::fs::read_to_string(&ran).unwrap().lines().map(str::to_string).collect();
    gated.sort();
    assert_eq!(gated, ["b", "c"], "each gated once");
    assert_eq!(w.recorded("Stacked"), 3, "none stacked again");
    for (slot, built) in [(1, "b"), (2, "c")] {
        let kept = w.data().cache(factorium::LineDir::Landing, "web", slot).join("target").join(built);
        assert!(kept.is_file(), "{built}'s build is back in its slot: {}", kept.display());
    }
}

/// A cut's finish holds a draining daemon's swap for seconds, whether its `wait` passed or failed.
/// On 2026-12-24 each such finish let queued landing gates start, which held the swap up to half an
/// hour more. No queued gate starts for it, and no landing is stacked: the daemon swaps once the
/// gate running ended, and the queued one starts after, in its place.
#[test]
fn a_cut_finishing_after_its_wait_lets_no_landing_into_a_swap_the_daemon_drains_for() {
    crate::fixture::each([("true", "CutMade"), ("false", "CutFailed")], async |(ends, recorded)| {
        let w = World::new();
        let link = w.running_as(&w.app, "factorium");
        w.app.settings_set(Some("swap_hold_max"), Some(60)).await.unwrap();
        let (release, gate, ran) = (w.dir.join("release-run"), w.dir.join("gate"), w.dir.join("ran"));
        let fast =
            format!("if test -e c; then echo x >> {}; elif test -e b; then {}; fi", ran.display(), w.holds(&gate));
        let cut = format!("[cut]\nsteps = [\"true\"]\nwait = \"({{long}}); {ends}\"\n");
        declares(&w, &release, &format!("[gate]\nfast = \"{fast}\"\nslow = \"true\"\n\n{cut}")).await;
        lands_alone(&w).await;
        w.ticks_to(&release.join("started")).await;
        done_while_it_runs(&w, 2, &["b"]).await;
        w.tick_stacked().await;
        until_file(&gate.join("started")).await;
        // No room beside #2's gate: #3's queues.
        w.host.reading.lock().unwrap().cpu_busy = 99;
        done_while_it_runs(&w, 3, &["c"]).await;
        w.tick_stacked().await;
        let queued = gates_waiting(&w).await;
        assert_eq!(queued.len(), 1, "#3 is stacked, its gate waits");
        w.links_newer("factorium", crate::fixture::OPENS);
        w.swap_held("0.1.0").await;
        w.advance(2);
        assert_eq!(w.tick_alone().await.restart, None, "#2's gate runs: the swap waits");

        // Room again, and #4 to stack, as the cut finishes.
        w.host.reading.lock().unwrap().cpu_busy = 10;
        done_while_it_runs(&w, 4, &["d"]).await;
        std::fs::write(release.join("release"), "").unwrap();
        crate::fixture::bounded("the cut's record", async {
            while w.recorded(recorded) == 0 {
                assert_eq!(w.tick_alone().await.restart, None, "#2's gate runs on");
                tokio::time::sleep(LOOK).await;
            }
        })
        .await;
        w.tick_stacked().await;
        assert_eq!(gates_waiting(&w).await, queued, "#3's gate waits on");
        let doctor = w.doctor().await;
        assert_eq!(stack_of(&doctor, "web#4"), &Value::Null, "#4 is not stacked: {doctor}");

        std::fs::write(gate.join("release"), "").unwrap();
        let swapped = crate::fixture::bounded("once #2's gate ended, the daemon swaps", async {
            loop {
                crate::fixture::bounded("what runs ends", w.app.held_ended()).await;
                if let Some(restart) = w.tick_alone().await.restart {
                    return restart;
                }
            }
        })
        .await;
        assert_eq!(swapped, link.to_string_lossy(), "to the binary Homebrew links");
        assert!(!ran.exists(), "no other gate started before the swap");

        let new = w.run();
        new.daemon_start().await.unwrap();
        assert_eq!(gates_waiting(&w).await, queued, "#3's in its place");
        let mut landed = Vec::new();
        crate::fixture::bounded("both land under the new daemon", async {
            while landed.len() < 2 {
                landed.extend(new.tick().await.unwrap().landed);
                crate::fixture::bounded("what runs ends", new.held_ended()).await;
            }
        })
        .await;
        assert_eq!(landed.iter().map(|l| &l["landed"]).collect::<Vec<_>>(), ["web#3", "web#4"]);
    });
}

/// A daemon that starts as the bottom landing's gate ran, its process gone with the one before,
/// and the one above it still waits its turn: that one's place keeps no stack, as the merge it
/// stands on has no gate left to prove it. Both are let go, to be stacked again.
#[tokio::test]
async fn a_daemon_started_anew_lets_go_a_stack_with_one_gate_that_ran_though_another_still_waits() {
    let w = World::new();
    let dir = w.dir.join("gate");
    declares(&w, &dir, "[gate]\nfast = \"{long}\"\n").await;
    w.tick_stacked().await;
    until_file(&dir.join("started")).await;
    // No room beside #1's gate: #2's queues.
    w.host.reading.lock().unwrap().cpu_busy = 99;
    done_while_it_runs(&w, 2, &["b"]).await;
    w.tick_stacked().await;
    assert_eq!(gates_waiting(&w).await.len(), 1, "#2's gate waits, #1's runs");
    let before = w.doctor().await;
    for issue in ["web#1", "web#2"] {
        assert!(stack_of(&before, issue).is_object(), "{issue} is stacked: {before}");
    }

    w.run().daemon_start().await.unwrap();
    let after = w.doctor().await;
    for issue in ["web#1", "web#2"] {
        assert!(stack_of(&after, issue)["merge"].is_null(), "{issue} is let go: {after}");
    }
    std::fs::write(dir.join("release"), "").unwrap();
    crate::fixture::bounded("#1's gate ends", w.app.held_ended()).await;
}
