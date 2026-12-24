//! Idle work: a checkout's `[idle]` steps run on its base tip only while the
//! host is idle, at most once per `every`, behind everything else the
//! heavy queue holds; they yield to what queues beside them, and a red run
//! goes to the watch.

use crate::fixture::WorkerCommands;
use std::path::PathBuf;

use factorium::Exclusive;
use factorium_domain::heavy::Asker;
use factorium_domain::settings::Resource;
use serde_json::{Value, json};

use crate::fixture::{
    BackendCall, LOOK, POLL, STUCK, World, bounded, entry, escaped, escaping, installing, link_bin, nice_is, own_nice,
    unlinked, until_file, worker,
};

/// A checkout `web` whose base declares `[idle]` with `steps`, `every`
/// seconds apart and within `limit`, as last fetched; and a kit.
async fn declares(w: &World, steps: &[String], every: u64, limit: u64) -> PathBuf {
    let web = w.checkout("web").await;
    w.kit().await;
    let steps: Vec<String> = steps.iter().map(|s| format!("{s:?}")).collect();
    let toml = format!(
        "[gate]\nfast = \"true\"\n\n[idle]\nsteps = [{}]\nevery = {every}\nlimit = {limit}\n",
        steps.join(", ")
    );
    w.land_by_hand("web", "factorium.toml", &toml);
    w.git(&web, &["fetch", "-q", "origin"]).unwrap();
    web
}

/// Ticks until a tick says idle work ended green or red; answers what it
/// said. Between ticks it waits for the run's steps to end, so it ticks a
/// few times, not once per turn of a spin: one tick starts it, the next
/// finds it ended.
pub(crate) async fn ended(w: &World) -> Value {
    let ticks = async {
        for _ in 0..3 {
            if let Some(v) = w.tick().await.idle.into_iter().find(|v| v.get("green").is_some()) {
                return v;
            }
            w.app.beside_ended().await;
        }
        panic!("three ticks and no idle work ended");
    };
    tokio::time::timeout(STUCK, ticks).await.expect("the idle work ends")
}

fn started(idle: &[Value]) -> bool {
    idle.iter().any(|v| v["idle"] == "web" && v["started"] == true)
}

#[test]
fn idle_work_left_without_every_or_limit_runs_once_a_day_within_an_hour() {
    let idle = factorium_domain::declared::read(Some("[idle]\nsteps = [\"./soak.sh\"]\n")).unwrap().idle.unwrap();
    assert_eq!((idle.every, idle.limit), (86400, 3600));
}

#[tokio::test]
async fn idle_work_runs_when_the_host_is_idle_and_not_again_within_every() {
    let w = World::new();
    declares(&w, &["echo all mutants caught".into()], 3600, 60).await;
    let t = w.tick().await;
    assert!(started(&t.idle), "{:?}", t.idle);
    assert_eq!(w.queued().await, ["idle work of web"], "it holds a heavy slot");
    let run = ended(&w).await;
    assert_eq!(run["green"], true, "{run}");
    assert_eq!(run["tip"], w.remote_tip("web", "main"), "on the base's tip");
    let d = w.app.doctor().await.unwrap();
    let last = &d["idle"][0]["last"];
    assert_eq!((last["green"].clone(), last["tail"].clone()), (json!(true), json!("all mutants caught")), "{d}");
    assert_eq!(w.queued().await, Vec::<String>::new());

    w.advance(59);
    assert_eq!(w.tick().await.idle, Vec::<Value>::new(), "not again within `every`");
    w.advance(2);
    assert!(started(&w.tick().await.idle), "again once `every` has passed");
    // The daemon stops before its next tick: the run ends with it, unrecorded.
    assert_eq!(w.app.run(&std::sync::atomic::AtomicBool::new(true), None).await.unwrap()["ticks"], 0);
    assert_eq!(w.queued().await, Vec::<String>::new(), "it left the queue");
    assert_eq!(w.app.doctor().await.unwrap()["idle"][0]["last"], d["idle"][0]["last"], "the first run is the last");
}

#[tokio::test]
async fn idle_work_waits_while_a_worker_works_or_a_heavy_command_runs() {
    let w = World::new();
    // A worker at work: the host is not idle.
    declares(&w, &["true".into()], 3600, 60).await;
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    let t = w.tick().await;
    assert!(t.started.is_some() && t.idle.is_empty(), "{t:?}");
    assert_eq!(w.tick().await.idle, Vec::<Value>::new(), "{t:?}");
    drop(w);

    let w = World::new();
    declares(&w, &["true".into()], 3600, 60).await;
    w.while_busy(async {
        // Room on the host and a new reading, but the queue holds a worker's heavy command.
        w.host.reading.lock().unwrap().cpu_busy = 10;
        w.advance(1);
        assert_eq!(w.tick().await.idle, Vec::<Value>::new());
        assert!(!w.queued().await.contains(&"idle work of web".to_string()));
    })
    .await;
    assert!(started(&w.tick().await.idle), "once the queue is empty");
    ended(&w).await;
}

/// A tick while idle work runs starts none beside it, overdue as it is: its
/// work dir is left as it made it.
#[tokio::test]
async fn a_tick_while_overdue_idle_work_runs_leaves_it_and_its_work_dir_be() {
    let w = World::new();
    let (web, answer, dir) = (w.checkout("web").await, w.dir.join("next.json"), w.dir.join("held"));
    std::fs::write(&answer, next(&[("deepen", "a.rs")])).unwrap();
    let line = format!(
        "touch mark && ( {} ) >/dev/null && test -f mark && echo slimfit 0.1.16 && cat '{}'",
        w.holds(&dir),
        answer.display()
    );
    w.land_by_hand("web", "factorium.toml", &format!("[idle]\ntasks = {line:?}\nevery = 60\nlimit = 60\n"));
    w.git(&web, &["fetch", "-q", "origin"]).unwrap();
    w.app.settings_set(Some("tasks_bound"), Some(600)).await.unwrap();
    // At 08:00 the tasks window is closed: off, it holds nothing here (tasks_window.rs tests it).
    w.app.settings_set_given(Some("tasks_window"), Some("off")).await.unwrap();
    w.host.reading.lock().unwrap().cpu_busy = 99;
    w.advance(1);
    assert!(started(&w.tick().await.idle));
    until_file(&dir.join("started")).await;
    assert_eq!(w.tick().await.idle, Vec::<Value>::new(), "it runs on");
    std::fs::write(dir.join("release"), "").unwrap();
    let run = ended(&w).await;
    assert_eq!(run["green"], true, "{run}");
}

/// Idle work whose steps ended green before a command queued beside it is
/// a run, recorded green: giving way ends only what still runs.
#[tokio::test]
async fn idle_work_that_ended_green_before_a_command_queued_beside_it_is_recorded_green() {
    let w = World::new();
    declares(&w, &["true".into()], 3600, 60).await;
    assert!(started(&w.tick().await.idle));
    w.app.beside_ended().await;
    w.host.reading.lock().unwrap().cpu_busy = 99;
    let cli = w.run();
    let wants = cli.worker_exclusive(None, &w.dir, "echo after");
    let ticks = async {
        w.until_queued("echo after").await;
        let t = w.tick().await;
        w.host.reading.lock().unwrap().cpu_busy = 10;
        w.poll(1).await;
        t
    };
    let (ran, t) = tokio::time::timeout(STUCK, async { tokio::join!(wants, ticks) }).await.expect("it ends");
    assert_eq!(ran.unwrap()["ok"], true);
    assert!(t.idle.iter().any(|v| v["idle"] == "web" && v["green"] == true), "{:?}", t.idle);
    assert_eq!(w.app.doctor().await.unwrap()["idle"][0]["last"]["green"], true, "{:?}", t.idle);
}

#[tokio::test]
async fn idle_work_yields_to_a_heavy_command_queued_beside_it_and_runs_next_idle_window() {
    let w = World::new();
    let dir = w.dir.join("mutants");
    declares(&w, &[w.holds(&dir)], 3600, 60).await;
    assert!(started(&w.tick().await.idle));
    until_file(&dir.join("started")).await;
    // No room beside it: the worker's command waits, until the idle work yields.
    w.host.reading.lock().unwrap().cpu_busy = 99;
    let cli = w.run();
    let wants = cli.worker_exclusive(None, &w.dir, "echo after");
    let ticks = async {
        w.until_queued("echo after").await;
        // This tick tells the idle work to stop; once it ended, the next collects it.
        assert_eq!(w.tick().await.idle, Vec::<Value>::new(), "it is not waited for");
        w.app.beside_ended().await;
        let t = w.tick().await;
        // The idle work yielded: the worker's command asks again.
        w.gone("idle work of web").await;
        w.poll(1).await;
        t
    };
    let (ran, t) = tokio::time::timeout(STUCK, async { tokio::join!(wants, ticks) }).await.expect("it yields");
    assert_eq!(ran.unwrap()["ok"], true, "the worker's command runs");
    assert!(t.idle.iter().any(|v| v["yielded"].is_string()), "{:?}", t.idle);
    assert_eq!(w.app.doctor().await.unwrap()["idle"][0]["last"], json!(null), "a yielded run is no run");
    w.host.reading.lock().unwrap().cpu_busy = 10;
    std::fs::remove_file(dir.join("started")).unwrap();
    assert!(started(&w.tick().await.idle), "the next idle window runs it again");
    until_file(&dir.join("started")).await;
    std::fs::write(dir.join("release"), "").unwrap();
    assert_eq!(ended(&w).await["green"], true);
}

/// Homebrew has a program of its steps unlinked as it installs it: the run is no run, and it runs
/// again; the program gone with no install under way, it is red.
#[tokio::test]
async fn idle_work_red_on_a_program_brew_installs_as_it_ran_is_not_recorded_and_runs_again() {
    for installs in [true, false] {
        let w = World::new();
        let link = w.dir.join("brew/bin/tool");
        let step = format!("test -e {} || {{ echo 'sh: tool: command not found'; exit 127; }}", link.display());
        declares(&w, &[step], 3600, 60).await;
        unlinked(&w.dir, "tool");
        let lock = installs.then(|| installing(&w.dir, "tool"));
        assert!(started(&w.tick().await.idle));
        w.app.beside_ended().await;
        let t = w.tick().await;
        assert_eq!(t.idle.iter().any(|v| v["yielded"].is_string()), installs, "{:?}", t.idle);
        let red = w.finding(&format!("idle:web:{}", w.remote_tip("web", "main"))).await;
        assert_eq!(red.is_none(), installs, "{red:?}");
        if let Some(lock) = lock {
            link_bin(&w.dir, "tool", w.app_now());
            drop(lock);
            assert_eq!(ended(&w).await["green"], true);
        }
    }
}

#[tokio::test]
async fn idle_work_past_its_limit_ends_red_with_its_tail() {
    let w = World::new();
    let dir = w.dir.join("long");
    declares(&w, &[format!("echo still mutating; {}", w.holds(&dir))], 3600, 60).await;
    assert!(started(&w.tick().await.idle));
    // The limit is the world's clock, not the step's own: the step has printed
    // before it runs out, however long a busy host leaves a background step waiting.
    until_file(&dir.join("started")).await;
    w.advance(2);
    let run = ended(&w).await;
    assert_eq!(run["green"], false, "{run}");
    let tail = run["tail"].as_str().unwrap();
    assert!(tail.contains("past its limit of 60s") && tail.contains("still mutating"), "{tail}");
    assert!(w.finding(&format!("idle:web:{}", w.remote_tip("web", "main"))).await.is_some());
}

/// OS sleep mid-run advances wall-clock `now()` without advancing awake time:
/// a whole-run deadline checks `Clock::awake()`, so wall-clock jumps past `limit`
/// neither end the running step, shrink the next step's `--timeout`, nor mark a
/// failing step as timed out; advancing awake time past `limit` still ends the
/// run as `past its limit`.
#[tokio::test]
async fn idle_work_deadline_uses_awake_time_across_os_sleep() {
    let w = World::new();
    let (dir1, dir2) = (w.dir.join("sleep1"), w.dir.join("sleep2"));
    let steps = [format!("echo step-one; {}", w.holds(&dir1)), format!("echo step-two; {}", w.holds(&dir2))];
    let web = declares(&w, &steps, 3600, 60).await;

    // Start run 1 with wall-clock already ahead of awake time (prior OS sleep),
    // so `deadline` must anchor on `awake()` rather than `now()`.
    w.clock.advance_wall(300_000);
    w.host.ran.lock().unwrap().clear();
    assert!(started(&w.tick().await.idle));
    until_file(&dir1.join("started")).await;

    // Simulated OS sleep past the 60s limit while step 1 runs: wall jumps 120s,
    // awake advances 10s. Step 1 must keep running.
    w.clock.advance_wall(120_000);
    w.clock.advance(10_000);
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    std::fs::write(dir1.join("release"), "").unwrap();

    // Step 2 starts with 50s of awake budget left (`--timeout 50`), not clamped to 1s.
    until_file(&dir2.join("started")).await;
    let calls = w.host.ran.lock().unwrap().clone();
    assert!(
        calls.iter().any(|c| c.contains("step-two") && c.contains("--timeout 50 ")),
        "step 2 should get remaining awake timeout (50s), not wall-clock: {calls:?}"
    );
    w.clock.advance_wall(120_000);
    std::fs::write(dir2.join("release"), "").unwrap();
    let run = ended(&w).await;
    assert_eq!(run["green"], true, "{run}");
    assert!(run["tail"].as_str().unwrap().contains("step-two"), "{run}");

    // Run 2: wall-clock jumps past `limit`, then the step exits non-zero.
    // `past_deadline` checks `awake()`, so a normal failure is not reclassified as `timed_out`.
    let fail_dir = w.dir.join("fail-after-sleep");
    let toml = format!(
        "[gate]\nfast = \"true\"\n\n[idle]\nsteps = [{:?}]\nevery = 3600\nlimit = 60\n",
        format!("echo broken; ({}); exit 1", w.holds(&fail_dir))
    );
    w.land_by_hand("web", "factorium.toml", &toml);
    w.git(&web, &["fetch", "-q", "origin"]).unwrap();
    w.advance(61);
    assert!(started(&w.tick().await.idle));
    until_file(&fail_dir.join("started")).await;
    w.clock.advance_wall(120_000);
    std::fs::write(fail_dir.join("release"), "").unwrap();
    let failed = ended(&w).await;
    assert_eq!(failed["green"], false, "{failed}");
    let tail = failed["tail"].as_str().unwrap();
    assert!(!tail.contains("past its limit") && tail.contains("broken"), "{tail}");

    // Run 3: advancing awake time past `limit` (with wall-clock far ahead of awake)
    // still ends the run as `past its limit of 60s`.
    let stuck_dir = w.dir.join("awake-timeout");
    let toml = format!(
        "[gate]\nfast = \"true\"\n\n[idle]\nsteps = [{:?}]\nevery = 3600\nlimit = 60\n",
        format!("echo still working; {}", w.holds(&stuck_dir))
    );
    w.land_by_hand("web", "factorium.toml", &toml);
    w.git(&web, &["fetch", "-q", "origin"]).unwrap();
    w.advance(61);
    assert!(started(&w.tick().await.idle));
    until_file(&stuck_dir.join("started")).await;
    w.clock.advance(61_000);
    let timed_out = ended(&w).await;
    assert_eq!(timed_out["green"], false, "{timed_out}");
    let tail = timed_out["tail"].as_str().unwrap();
    assert!(tail.contains("past its limit of 60s") && tail.contains("still working"), "{tail}");
}

#[tokio::test]
async fn idle_work_runs_below_factoriums_priority() {
    let w = World::new();
    declares(&w, &[nice_is("-gt", own_nice())], 3600, 60).await;
    w.tick().await;
    let run = ended(&w).await;
    assert_eq!(run["green"], true, "{run}");
}

/// How many work dirs the backend was asked to make for idle work.
fn creates(w: &World) -> usize {
    let ran = w.host.ran.lock().unwrap();
    ran.iter().filter(|c| c.contains("worktree create") && c.contains("idle ")).count()
}

/// `web`'s tasks overdue, the tasks window open.
async fn overdue(w: &World) {
    let answer = finds_tasks(w).await;
    std::fs::write(&answer, next(&[("deepen", "a.rs")])).unwrap();
    w.app.settings_set(Some("tasks_bound"), Some(600)).await.unwrap();
    // At 08:00 the tasks window is closed: off, it holds nothing here (tasks_window.rs tests it).
    w.app.settings_set_given(Some("tasks_window"), Some("off")).await.unwrap();
}

/// Seen 2026-12-23: with no room in the queue, each tick made overdue idle work's work dir and
/// threw it away, 41 s of a 62 s tick. It waits in one work dir, its one entry keeping its place,
/// also under rules a newer binary replaced (the daemon execs that binary after the tick).
#[tokio::test]
async fn overdue_idle_work_without_room_waits_in_one_work_dir_at_one_place_and_starts_once_there_is_room() {
    let w = World::new();
    overdue(&w).await;
    let web = Asker::Idle { checkout: "web".into() };
    w.while_busy(async {
        w.advance(1);
        assert_eq!(w.tick().await.idle, Vec::<Value>::new(), "it waits behind what runs");
        let place = (entry(&w, &web).await, w.queued_entry("idle work of web").await["queued_at"].clone());
        for _ in 0..3 {
            w.advance(1);
            assert_eq!(w.tick().await.idle, Vec::<Value>::new());
        }
        let now = (entry(&w, &web).await, w.queued_entry("idle work of web").await["queued_at"].clone());
        assert_eq!(now, place, "it keeps its place");
        assert_eq!(creates(&w), 1, "one work dir, however many ticks it waits");
    })
    .await;
    let run = ended(&w).await;
    assert_eq!((run["green"].clone(), run["filed"].clone()), (json!(true), json!([1])), "{run}");
    assert_eq!(creates(&w), 1);
    assert_eq!(w.queued().await, Vec::<String>::new());
}

/// Waiting, it is due no more: its idle work turned off here, it leaves the queue and its work dir goes.
#[tokio::test]
async fn overdue_idle_work_no_longer_due_while_it_waits_leaves_the_queue_and_its_work_dir() {
    let w = World::new();
    overdue(&w).await;
    w.while_busy(async {
        let running = w.queued().await;
        w.advance(1);
        w.tick().await;
        assert_eq!(w.queued().await.len(), running.len() + 1);
        w.app.checkout_edit("web", None, Some(false)).await.unwrap();
        for _ in 0..3 {
            w.tick().await;
        }
        assert_eq!(w.queued().await, running);
        w.app.beside_ended().await;
        assert!(!w.dir.join("worktrees/idle-web").exists(), "its work dir is gone");
    })
    .await;
}

/// The backend slow to make the work dir holds no tick, and no second run starts beside it.
#[tokio::test]
async fn ticks_go_on_while_idle_work_s_work_dir_is_made_and_no_second_run_starts() {
    let w = World::new();
    for c in ["api", "web"] {
        let path = w.checkout(c).await;
        let toml = "[idle]\nsteps = [\"true\"]\nevery = 3600\nlimit = 60\n";
        std::fs::remove_dir_all(w.land_by_hand(c, "factorium.toml", toml)).unwrap();
        w.git(&path, &["fetch", "-q", "origin"]).unwrap();
    }
    let (makes, release) = crate::work_dirs::backend_held(&w, BackendCall::Create, "idle");
    assert_eq!(bounded("a tick", w.tick_alone()).await.idle, Vec::<Value>::new());
    let first = makes.recv_timeout(STUCK).unwrap();
    for _ in 0..3 {
        assert_eq!(bounded("a tick", w.tick_alone()).await.idle, Vec::<Value>::new());
    }
    assert_eq!(makes.try_recv().ok(), None, "no other beside {first}");
    assert_eq!(creates(&w), 1);
    // Every later create goes through at once.
    drop(release);
    let mut ran = [ended(&w).await, ended(&w).await].map(|r| r["idle"].as_str().unwrap().to_string());
    ran.sort();
    assert_eq!(ran, ["api", "web"], "one after the other");
}

/// What slimfit's `next --all` answers with tasks of each `(kind, file)`.
pub(crate) fn next(tasks: &[(&str, &str)]) -> String {
    let task = |(kind, file): &(&str, &str)| {
        let summary = format!("{file}: 316 lines, changed in 28 commits in 90 days");
        json!({ "kind": kind, "files": [file], "summary": summary, "steps": "Deepen it.", "accept": "slimfit check" })
    };
    let tasks: Vec<Value> = tasks.iter().map(task).collect();
    serde_json::to_string_pretty(&json!({ "next": "do the task", "tasks": tasks })).unwrap()
}

/// A checkout `web` whose idle work's tasks line reads slimfit 0.1.16, then
/// what the file it answers holds, at most once a minute. No kit: no worker
/// takes what is filed, so the host stays idle.
pub(crate) async fn finds_tasks(w: &World) -> PathBuf {
    finds_tasks_every(w, 60).await
}

/// [`finds_tasks`], `every` seconds apart.
pub(crate) async fn finds_tasks_every(w: &World, every: u64) -> PathBuf {
    let web = w.checkout("web").await;
    let answer = w.dir.join("next.json");
    let line = format!("echo slimfit 0.1.16 && cat '{}'", answer.display());
    let toml = format!("[idle]\ntasks = {line:?}\nevery = {every}\nlimit = 60\n");
    let clone = w.dir.join("edit");
    let remote = w.dir.join("remotes/web.git");
    w.git(&w.dir, &["clone", "-q", &remote.to_string_lossy(), &clone.to_string_lossy()]).unwrap();
    w.commit(&clone, "factorium.toml", &toml);
    // As landed: proving holds it too, so no promotion merges it.
    w.git(&clone, &["push", "-q", "origin", "main", "main:proving"]).unwrap();
    w.git(&web, &["fetch", "-q", "origin"]).unwrap();
    answer
}

/// The next idle run, a minute on: the issues it filed.
async fn files(w: &World) -> Value {
    w.advance(2);
    let run = ended(w).await;
    assert_eq!(run["green"], true, "{run}");
    run["filed"].clone()
}

#[tokio::test]
async fn a_list_closed_by_hand_holds_nothing_back_and_an_answer_of_no_tasks_is_red() {
    let w = World::new();
    let answer = finds_tasks(&w).await;
    std::fs::write(&answer, next(&[("deepen", "a.rs")])).unwrap();
    assert_eq!(files(&w).await, json!([1]));
    assert_eq!(files(&w).await, json!([]), "none while it is open");

    // Closed by hand, without a landing, it holds nothing back: a verdict
    // to leave a task is its worker's why, or the tool's keep in the repo.
    w.app.issue_close("web", 1, "left as it is").await.unwrap();
    assert_eq!(files(&w).await, json!([2]), "listed still, it is filed again");

    std::fs::write(&answer, "no tasks").unwrap();
    w.advance(2);
    let run = ended(&w).await;
    assert_eq!(run["green"], false, "{run}");
    assert!(run["tail"].as_str().unwrap().contains("printed no answer"), "{run}");

    // An empty `tasks` is a tool with nothing to do: green, nothing filed.
    // One answer lacking `tasks` reddens the run, whatever the others list.
    std::fs::write(&answer, "{\"tasks\": []}").unwrap();
    let run = w.run().idle_now("web").await.unwrap();
    assert_eq!((run["green"].clone(), run["filed"].clone()), (json!(true), json!([])), "{run}");
    assert_eq!(run["tail"], "", "a green run's tail quotes no stdout: {run}");
    std::fs::write(&answer, "{\"tasks\": []}\n{\"by\": \"truefit next --all\"}").unwrap();
    let run = w.run().idle_now("web").await.unwrap();
    assert_eq!(run["green"], false, "{run}");
    assert!(run["tail"].as_str().unwrap().contains("listing no `tasks`"), "{run}");
}

/// A tool says why it failed on either stream: a red tasks line's `tail`,
/// and so the finding, holds the end of both. Red past `episode_bound`, it goes to the watch.
#[tokio::test]
async fn a_red_tasks_line_leaves_the_error_it_answered_in_its_tail_and_opens_an_episode() {
    let w = World::new();
    let (web, out, err) = (w.checkout("web").await, w.dir.join("out"), w.dir.join("err"));
    // From files: the tail names the line too, which would hold what it echoes.
    std::fs::write(&out, r#"{"error": ["no node_modules"]}"#).unwrap();
    std::fs::write(&err, "exit status: 0").unwrap();
    let line = format!("cat '{}' >&2; cat '{}'; exit 2", err.display(), out.display());
    w.land_by_hand("web", "factorium.toml", &format!("[idle]\ntasks = {line:?}\nevery = 3600\nlimit = 60\n"));
    w.git(&web, &["fetch", "-q", "origin"]).unwrap();
    w.tick().await;
    let run = ended(&w).await;
    assert_eq!(run["green"], false, "{run}");
    assert!(run["tail"].as_str().unwrap().contains("failed"), "{run}");
    let key = format!("idle:web:{}", w.remote_tip("web", "main"));
    let found = w.finding(&key).await.expect("a finding");
    for said in [&run["tail"], &found["what"]] {
        let said = said.as_str().unwrap();
        assert!(said.contains(r#"{"error": ["no node_modules"]}"#) && said.contains("exit status: 0"), "{said}");
    }
    w.advance(6);
    w.tick().await;
    let episodes = w.app.watch_next().await.unwrap()["episodes"].clone();
    assert!(episodes.get(&key).is_some(), "{episodes}");
}

/// A task whose issue landed is held back while its landing is on proving
/// but not in the tip a run reads; the first run whose tip holds it, after
/// the promotion, files it again if the tool still lists it.
#[tokio::test]
async fn a_landed_task_is_held_back_until_its_landing_is_in_the_tip_read() {
    let w = World::new();
    let answer = finds_tasks(&w).await;
    // The declaration was pushed to the base alone: proving follows it, as
    // a promotion would have it.
    w.git(&w.dir.join("edit"), &["push", "-q", "origin", "main:proving"]).unwrap();
    w.kit().await;
    // At 08:00 the tasks window is closed: off, it holds nothing here (tasks_window.rs tests it).
    w.app.settings_set_given(Some("tasks_window"), Some("off")).await.unwrap();
    std::fs::write(&answer, next(&[("deepen", "a.rs")])).unwrap();
    w.run().idle_now("web").await.unwrap();
    // #2 keeps the checkout busy, so only the hand promotes.
    w.app.settings_set(Some("silent_bound"), Some(100_000)).await.unwrap();
    w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
    w.tick().await;
    w.tick().await;
    let landed = w.lands("web", 1, "a").await.commit;
    let run = w.run().idle_now("web").await.unwrap();
    assert_eq!(run["filed"], json!([]), "its landing is not in the tip read: {run}");
    w.app.promote("web").await.unwrap();
    let run = w.run().idle_now("web").await.unwrap();
    assert_eq!(run["tip"], landed.as_str(), "{run}");
    assert_eq!(run["filed"], json!([3]), "in the tip read and listed still, it is work not done: {run}");
}

#[tokio::test]
async fn tasks_overdue_by_tasks_bound_are_filed_on_a_host_never_idle() {
    let w = World::new();
    let answer = finds_tasks(&w).await;
    std::fs::write(&answer, next(&[("deepen", "a.rs")])).unwrap();
    w.app.settings_set(Some("tasks_bound"), Some(600)).await.unwrap();
    // At 08:00 the tasks window is closed: off, it holds nothing here (tasks_window.rs tests it).
    w.app.settings_set_given(Some("tasks_window"), Some("off")).await.unwrap();
    // No room on the host, ever: it is never idle.
    w.host.reading.lock().unwrap().cpu_busy = 99;
    w.advance(1);
    let run = ended(&w).await;
    assert_eq!((run["green"].clone(), run["filed"].clone()), (json!(true), json!([1])), "never read: overdue at once");
    w.app.issue_close("web", 1, "deepened").await.unwrap();
    std::fs::write(&answer, next(&[("deepen", "b.rs")])).unwrap();
    w.advance(2);
    assert_eq!(w.tick().await.idle, Vec::<Value>::new(), "past `every`, but the host is not idle");
    w.advance(10);
    let run = ended(&w).await;
    assert_eq!(run["filed"], json!([2]), "past `every` and `tasks_bound`: {run}");
}

/// A checkout whose idle work is off on this host (factorium#271) starts
/// no idle run here, on an idle host or past `tasks_bound`, so files no
/// task, and its red last run is no finding; `factorium idle` still runs
/// and files. Turned back on, the next tick starts it.
#[tokio::test]
async fn idle_work_turned_off_on_a_host_runs_only_by_hand_there() {
    let w = World::new();
    let answer = finds_tasks(&w).await;
    w.kit().await;
    w.app.settings_set(Some("tasks_bound"), Some(600)).await.unwrap();
    std::fs::write(&answer, "no tasks").unwrap();
    let run = w.run().idle_now("web").await.unwrap();
    assert_eq!(run["green"], false, "{run}");
    let idle_found =
        |d: &Value| d["findings"].as_array().unwrap().iter().any(|f| f["key"].as_str().unwrap().starts_with("idle:"));
    assert!(idle_found(&w.app.doctor().await.unwrap()), "red, it is a finding while on");

    let refused = w.app.checkout_edit("web", Some(Some("roles/r")), Some(false)).await.unwrap_err();
    assert_eq!(refused.code, "no_role", "a refused role turns nothing");
    assert_eq!(w.app.checkout_edit("nowhere", None, Some(false)).await.unwrap_err().code, "no_checkout");
    let off = w.app.checkout_edit("web", None, Some(false)).await.unwrap();
    assert_eq!((off["idle_off"].clone(), off["role"].clone()), (json!(true), json!(null)), "{off}");
    assert_eq!(w.app.checkout_list().await.unwrap()[0]["idle_off"], true, "the list shows it");
    assert!(!idle_found(&w.app.doctor().await.unwrap()), "off, its red run is no finding");
    std::fs::write(&answer, next(&[("deepen", "a.rs")])).unwrap();
    w.advance(2);
    assert_eq!(w.tick().await.idle, Vec::<Value>::new(), "idle host, past `every`: off, none starts");
    w.host.reading.lock().unwrap().cpu_busy = 99;
    w.advance(700);
    assert_eq!(w.tick().await.idle, Vec::<Value>::new(), "past `tasks_bound`: off, none starts");
    assert_eq!(w.app.doctor().await.unwrap()["idle"][0]["overdue"], json!(null), "off, not overdue");
    assert_eq!(w.queued().await, Vec::<String>::new());
    assert_eq!(w.app.issue_list(Some("web"), false).await.unwrap(), json!([]), "no task filed");

    let run = w.run().idle_now("web").await.unwrap();
    assert_eq!((run["green"].clone(), run["filed"].clone()), (json!(true), json!([1])), "by hand it runs: {run}");

    w.app.checkout_edit("web", Some(None), Some(true)).await.unwrap();
    assert_eq!(w.app.checkout_list().await.unwrap()[0]["idle_off"], false);
    w.advance(700);
    assert!(started(&w.tick().await.idle), "on again, past `tasks_bound`, it starts");
    ended(&w).await;
}

/// Idle work runs through the one heavy run (factorium#136): `unqueue` ends
/// its whole process tree as it does any running entry's — a later step's
/// too, its session noted at a tick — and the next tick finds it gone,
/// unrecorded, so it is due again.
#[tokio::test]
async fn unqueue_ends_running_idle_work_and_its_whole_process_tree() {
    let w = World::new();
    let dir = w.dir.join("escaping");
    declares(&w, &["true".into(), escaping(&w, &dir)], 3600, 60).await;
    assert!(started(&w.tick().await.idle));
    let pids = escaped(&dir).await;
    assert_eq!(w.tick().await.idle, Vec::<Value>::new(), "it runs on");
    let id = entry(&w, &Asker::Idle { checkout: "web".into() }).await;
    let unqueued = w.run().unqueue(id).await.unwrap();
    assert_eq!(unqueued["ended"], true, "{unqueued}");
    pids.assert_ended();
    // Its processes gone, its run ends beside the ticks: once it ended, the next tick collects it.
    w.app.beside_ended().await;
    let t = w.tick().await;
    assert!(t.idle.iter().any(|v| v["idle"] == "web" && v["yielded"] == "unqueued"), "{:?}", t.idle);
    assert_ne!(
        entry(&w, &Asker::Idle { checkout: "web".into() }).await,
        id,
        "unrecorded, it is due again: a new entry"
    );
    assert_eq!(w.app.doctor().await.unwrap()["idle"][0]["last"], json!(null), "an unqueued run is no run");
    // The daemon stops: the run it started again ends with it.
    w.app.run(&std::sync::atomic::AtomicBool::new(true), None).await.unwrap();
    assert_eq!(w.queued().await, Vec::<String>::new());
}

/// `factorium idle` runs the idle work now on a host whose worker works:
/// steps, then tasks line, through the queue at background priority. A tick
/// that finds the host busy does not end it, and its record is the last run.
#[tokio::test]
async fn idle_by_hand_runs_now_on_a_busy_host_and_a_busy_tick_leaves_it_be() {
    let w = World::new();
    let dir = w.dir.join("forced");
    declares(&w, &[nice_is("-gt", own_nice()), format!("echo soaked; {}", w.holds(&dir))], 3600, 60).await;
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    let t = w.tick().await;
    assert!(t.started.is_some() && t.idle.is_empty(), "a worker works: {t:?}");
    let cli = w.run();
    let forced = cli.idle_now("web");
    let ticks = async {
        until_file(&dir.join("started")).await;
        let t = w.tick().await;
        assert_eq!(t.idle, Vec::<Value>::new(), "{t:?}");
        assert!(w.queued().await.contains(&"idle work of web".to_string()), "a busy tick does not end it");
        std::fs::write(dir.join("release"), "").unwrap();
    };
    let (run, ()) = tokio::time::timeout(STUCK, async { tokio::join!(forced, ticks) }).await.expect("it ends");
    let run = run.unwrap();
    assert_eq!((run["green"].clone(), run["tail"].clone()), (json!(true), json!("soaked")), "{run}");
    assert_eq!(run["tip"], w.remote_tip("web", "main"), "on the base's tip");
    assert!(run["took_ms"].is_u64(), "{run}");
    let last = w.app.doctor().await.unwrap()["idle"][0]["last"].clone();
    for field in ["tip", "at", "green", "took_ms", "tail"] {
        assert_eq!(last[field], run[field], "{field}: {last}");
    }
}

/// A run by hand files its tasks by the one rule: a checkout whose issue of
/// them is open gets no other. Its start begins `every` again for the daemon's runs.
#[tokio::test]
async fn idle_by_hand_files_tasks_by_the_one_rule_and_starts_every_again() {
    let w = World::new();
    let answer = finds_tasks(&w).await;
    std::fs::write(&answer, next(&[("deepen", "a.rs"), ("deepen", "b.rs")])).unwrap();
    let run = w.run().idle_now("web").await.unwrap();
    assert_eq!((run["green"].clone(), run["filed"].clone()), (json!(true), json!([1])), "{run}");
    let again = w.run().idle_now("web").await.unwrap();
    assert_eq!(again["filed"], json!([]), "its issue is open: {again}");
    assert_eq!(w.tick().await.idle, Vec::<Value>::new(), "`every` counts from the run by hand");
    w.advance(2);
    assert!(started(&w.tick().await.idle), "once `every` has passed");
    assert_eq!(ended(&w).await["filed"], json!([]));
}

/// While a run by hand holds the queue, the daemon starts no idle work of
/// its own beside it, overdue tasks among them: one at a time on the host.
#[tokio::test]
async fn while_a_run_by_hand_runs_the_daemon_starts_no_idle_work_overdue_as_it_is() {
    let w = World::new();
    let (web, answer, dir) = (w.checkout("web").await, w.dir.join("next.json"), w.dir.join("held"));
    std::fs::write(&answer, next(&[("deepen", "a.rs")])).unwrap();
    let tasks = format!("echo slimfit 0.1.16 && cat '{}'", answer.display());
    let toml = format!("[idle]\nsteps = [{:?}]\ntasks = {tasks:?}\nevery = 60\nlimit = 600\n", w.holds(&dir));
    w.land_by_hand("web", "factorium.toml", &toml);
    w.git(&web, &["fetch", "-q", "origin"]).unwrap();
    w.app.settings_set(Some("tasks_bound"), Some(600)).await.unwrap();
    let cli = w.run();
    let forced = cli.idle_now("web");
    let ticks = async {
        until_file(&dir.join("started")).await;
        // Room on the host: the queue would start another.
        w.host.reading.lock().unwrap().cpu_busy = 10;
        w.advance(1);
        let t = w.tick().await;
        assert_eq!(t.idle, Vec::<Value>::new(), "never run, its tasks are overdue: {t:?}");
        assert_eq!(w.queued().await, ["idle work of web"], "the run by hand alone");
        std::fs::write(dir.join("release"), "").unwrap();
    };
    let (run, ()) = tokio::time::timeout(STUCK, async { tokio::join!(forced, ticks) }).await.expect("it ends");
    assert_eq!(run.unwrap()["filed"], json!([1]));
}

#[tokio::test]
async fn idle_by_hand_is_refused_without_idle_work_and_while_idle_work_runs() {
    let w = World::new();
    w.checkout("web").await;
    let no = w.app.idle_now("web").await.unwrap_err();
    assert_eq!(no.code, "no_idle", "{}", no.message);
    assert!(no.message.contains("[idle]"), "{}", no.message);
    drop(w);

    let w = World::new();
    let dir = w.dir.join("long");
    declares(&w, &[w.holds(&dir)], 3600, 60).await;
    assert!(started(&w.tick().await.idle));
    until_file(&dir.join("started")).await;
    let id = entry(&w, &Asker::Idle { checkout: "web".into() }).await;
    let runs = w.run().idle_now("web").await.unwrap_err();
    assert_eq!(runs.code, "idle_runs", "{}", runs.message);
    assert!(runs.message.contains(&format!("`factorium unqueue {id}`")), "{}", runs.message);
    std::fs::write(dir.join("release"), "").unwrap();
    assert_eq!(ended(&w).await["green"], true, "the running one is left be");
}

#[test]
fn a_red_run_is_due_again_once_the_base_moves_past_its_tip_a_green_one_after_every() {
    use factorium_domain::idle::{Idle, Run};
    let last = |green| Idle { last: Some(Run { tip: "a".into(), at: 0, green, ..Run::default() }) };
    let (every, now) = (3_600_000, 60_000);
    assert!(last(false).due(every, now, "b"), "red, the base moved: at once");
    assert!(!last(true).due(every, now, "b"), "green: after `every`");
    assert!(!last(false).due(every, now, "a"), "red, the base where it was: after `every`");
    assert!(last(false).due(every, every, "a") && last(true).due(every, every, "b"));
}

/// Seen 2026-12-02: a red run stayed a finding for a day after its fix
/// was promoted, and the watch was handed it again.
#[tokio::test]
async fn a_red_idle_run_runs_again_on_the_next_idle_tick_once_a_promotion_moves_the_base() {
    let w = World::new();
    let web = w.checkout("web").await;
    w.kit().await;
    let toml = "[gate]\nfast = \"true\"\n\n[idle]\nsteps = [\"test -f FIXED\"]\nevery = 86400\nlimit = 60\n";
    let clone = w.push_by_hand("web", "main", "factorium.toml", toml);
    w.git(&clone, &["push", "-q", "origin", "main:proving"]).unwrap();
    w.git(&web, &["fetch", "-q", "origin"]).unwrap();
    let red = ended(&w).await;
    assert_eq!(red["green"], false, "{red}");

    w.app.issue_add("web", "fix", "body", false, &[]).await.unwrap();
    let t = w.tick().await;
    assert!(t.started.is_some() && t.idle.is_empty(), "the base where it was: {t:?}");
    w.done(&worker(&w.app).await, "FIXED", "x").await;
    w.gated().await;
    let t = w.tick().await;
    assert!(t.lines.iter().any(|l| l["promoted"] == "web"), "{:?}", t.lines);
    let moved = w.remote_tip("web", "main");
    assert_ne!(red["tip"], moved.as_str());
    // The promotion's tick is several: the run it starts may end within them, or after.
    let run = match t.idle.into_iter().find(|v| v.get("green").is_some()) {
        Some(run) => run,
        None => ended(&w).await,
    };
    assert_eq!((run["tip"].clone(), run["green"].clone()), (json!(moved), json!(true)), "{run}");
}

/// Idle work whose work dir cannot be made fails its start: doctor names it. The tick that
/// starts it once it can names it no more: unlike a move's, an idle run's outcome is not its start's.
#[tokio::test]
async fn idle_work_that_could_not_start_is_named_until_a_tick_starts_it() {
    let w = World::new();
    declares(&w, &["echo ok".into()], 3600, 60).await;
    let taken = w.names_taken("idle-web");
    let what = async || w.finding("failing:web").await.map(|f| f["what"].as_str().unwrap().to_string());
    assert!(!started(&w.tick().await.idle));
    assert!(what().await.is_some_and(|s| s.contains("idle: backend")), "{:?}", what().await);
    std::fs::remove_dir_all(&taken).unwrap();
    assert!(started(&w.tick().await.idle));
    assert_eq!(what().await, None, "its start went well");
}

/// Checkout `name`, whose idle work runs `step` within 60 s and, so declared, holds `resources`.
async fn declares_holding(w: &World, name: &str, step: &str, resources: &str) {
    let checkout = w.checkout(name).await;
    let toml = format!("[idle]\nsteps = [{step:?}]\nlimit = 60\nresources = [{resources}]\n");
    // Each repo's of its own: the clone stays the first one's.
    std::fs::remove_dir_all(w.land_by_hand(name, "factorium.toml", &toml)).unwrap();
    w.git(&checkout, &["fetch", "-q", "origin"]).unwrap();
}

/// Declares the host's resource MAC, of one slot.
async fn one_mac(w: &World) {
    w.app.resource_declare("MAC", Some(Resource { slots: 1, ..Resource::default() }), false).await.unwrap();
}

/// What asks for MAC alone, nothing of the host's: a device's user.
fn on_mac() -> Exclusive {
    Exclusive { resources: vec!["MAC".into()], ..Exclusive::default() }
}

/// The idle work's entry in doctor's `heavy`.
async fn idle_entry(w: &World) -> Option<Value> {
    let heavy = w.doctor().await["heavy"].clone();
    heavy.as_array().unwrap().iter().find(|e| e["what"].as_str().unwrap().starts_with("idle work of")).cloned()
}

/// Seen 2026-12-15: an idle benchmark booted simulators beside another checkout's gate, outside
/// the one slot the host keeps for them.
#[tokio::test]
async fn idle_work_naming_a_resource_queues_for_it_besides_the_host_and_its_wait_is_not_its_limit() {
    let w = World::new();
    one_mac(&w).await;
    let (device, ran) = (w.dir.join("device"), w.dir.join("ran"));
    declares_holding(&w, "web", &format!("touch '{}'", ran.display()), "\"MAC\"").await;
    let (other, cli) = (w.run(), w.run());
    let line = w.holds(&device);
    let holder = other.heavy_run_as(&w.dir, &line, on_mac());
    let idle = async {
        until_file(&device.join("started")).await;
        cli.idle_now("web").await
    };
    let looks = async {
        let entry = loop {
            if let Some(e) = idle_entry(&w).await {
                break e;
            }
            tokio::time::sleep(LOOK).await;
        };
        assert_eq!(entry["resources"], json!(["host", "MAC"]), "{entry}");
        // Past its limit of 60 s, still waiting.
        for _ in 0..40 {
            w.clock.advance(POLL);
            tokio::time::sleep(LOOK).await;
        }
        w.advance(2);
        let entry = idle_entry(&w).await.expect("it waits");
        assert_eq!((entry["started_at"].clone(), entry["waits_for"].clone()), (Value::Null, json!("MAC")), "{entry}");
        assert!(!ran.exists(), "its step has not run");
        std::fs::write(device.join("release"), "").unwrap();
        while !ran.exists() {
            w.clock.advance(POLL);
            tokio::time::sleep(LOOK).await;
        }
    };
    let (held, run, ()) =
        tokio::time::timeout(STUCK, async { tokio::join!(holder, idle, looks) }).await.expect("it runs");
    held.unwrap();
    assert_eq!(run.unwrap()["green"], true);
}

/// The daemon's idle work whose resource is held starts at no tick, and holds up no other
/// checkout's; running, it gives the resource up to whoever asks for that alone.
#[tokio::test]
async fn the_daemons_idle_work_waits_for_its_resource_holding_up_no_other_and_yields_it() {
    let w = World::new();
    one_mac(&w).await;
    let (device, held) = (w.dir.join("device"), w.dir.join("held"));
    declares_holding(&w, "api", &w.holds(&held), "\"MAC\"").await;
    declares_holding(&w, "web", "true", "").await;
    let other = w.run();
    let line = w.holds(&device);
    let first = other.heavy_run_as(&w.dir, &line, on_mac());
    let ticks = async {
        until_file(&device.join("started")).await;
        let run = ended(&w).await;
        assert_eq!((run["idle"].clone(), run["green"].clone()), (json!("web"), json!(true)), "{run}");
        assert_eq!(w.tick().await.idle, Vec::<Value>::new(), "api's waits for MAC");
        std::fs::write(device.join("release"), "").unwrap();
    };
    let (ran, ()) = tokio::time::timeout(STUCK, async { tokio::join!(first, ticks) }).await.expect("web's runs");
    ran.unwrap();

    let started = w.tick().await.idle;
    assert!(started.iter().any(|v| v["idle"] == "api" && v["started"] == true), "{started:?}");
    assert_eq!(idle_entry(&w).await.unwrap()["resources"], json!(["host", "MAC"]));
    until_file(&held.join("started")).await;
    let second = other.heavy_run_as(&w.dir, "true", on_mac());
    let ticks = async {
        while !w.queued().await.contains(&"true".to_string()) {
            tokio::time::sleep(LOOK).await;
        }
        let mut said = w.tick().await.idle;
        w.app.beside_ended().await;
        said.extend(w.tick().await.idle);
        assert!(said.iter().any(|v| v["idle"] == "api" && v.get("yielded").is_some()), "{said:?}");
        w.clock.advance(POLL);
    };
    let (ran, ()) = tokio::time::timeout(STUCK, async { tokio::join!(second, ticks) }).await.expect("MAC is given up");
    assert_eq!(ran.unwrap()["ok"], true);
}

/// As a gate naming one is: red, the fix named, and nothing run.
#[tokio::test]
async fn idle_work_naming_a_resource_the_host_does_not_declare_is_red_with_the_fix() {
    let w = World::new();
    let ran = w.dir.join("ran");
    declares_holding(&w, "web", &format!("touch '{}'", ran.display()), "\"MAC\"").await;
    let run = ended(&w).await;
    assert_eq!(run["green"], false, "{run}");
    let found = w.finding(&format!("idle:web:{}", w.remote_tip("web", "main"))).await.expect("a finding");
    let by_hand = w.run().idle_now("web").await.unwrap();
    for said in [&run["tail"], &found["what"], &by_hand["tail"]] {
        let said = said.as_str().unwrap();
        assert!(said.contains("[idle] resources: the host declares no resource MAC"), "{said}");
        assert!(said.contains("factorium settings --resource MAC --slots 1"), "{said}");
    }
    assert!(!ran.exists(), "its step never ran");
    one_mac(&w).await;
    assert_eq!(w.run().idle_now("web").await.unwrap()["green"], true, "once it is declared");
}
