//! The host's reading at each heavy entry's start and end, kept with the
//! entry: how loaded the host was as a gate started and ran is read afterwards
//! from factorium's own records, not from someone's `uptime`.

use crate::fixture::WorkerCommands;
use serde_json::json;

use crate::fixture::{CLAUDE, STUCK, World, id, until_file, worker};

impl World {
    /// Sets the fake host's reading: its load, % of the cores, and its busy share.
    fn reads(&self, load: u64, cpu_busy: u64) {
        let mut r = self.host.reading.lock().unwrap();
        (r.load, r.cpu_busy) = (load, cpu_busy);
    }
}

#[tokio::test]
async fn a_heavy_run_keeps_the_hosts_reading_at_its_start_and_at_its_end() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let dir = w.dir.join("held");
    let line = w.holds(&dir);
    w.reads(40, 30);
    let cli = w.run();
    let start = json!({ "load": 40, "cpu_busy": 30 });
    let body = async {
        until_file(&dir.join("started")).await;
        // Running, its start reading where the entry is shown: doctor and `heavy depth`.
        let entry = w.queued_entry(&line).await;
        assert_eq!(entry["start_load"], start, "{entry}");
        assert!(entry["waited_out"].is_null(), "it started on a calm host: {entry}");
        let depth = w.run().heavy_depth().await.unwrap();
        assert_eq!(depth["entries"][0]["start_load"], start, "{depth}");
        w.reads(70, 55);
        std::fs::write(dir.join("release"), "").unwrap();
    };
    let both = async { tokio::join!(cli.worker_exclusive(Some(id(&wk)), &dir, &line), body) };
    let (ran, ()) = tokio::time::timeout(STUCK, both).await.expect("it runs");
    let end = json!({ "load": 70, "cpu_busy": 55 });
    assert_eq!(ran.unwrap()["load"], json!({ "start_load": start, "end_load": end }));

    // Ended, its readings are in the store with its run, as `issue show --steps` reads them.
    let shown = w.app.issue_show_steps("web", 1).await.unwrap();
    let run = &shown["spent"]["attempts"][0]["steps"]["heavy"][0];
    assert_eq!((&run["start_load"], &run["end_load"]), (&start, &end), "{run}");

    // A gate's result carries them too.
    let gated = w.app.worker_gate(id(&wk)).await.unwrap();
    assert_eq!(gated["load"], json!({ "start_load": end, "end_load": end }), "{gated}");
}

#[tokio::test]
async fn a_red_landing_is_told_the_hosts_reading_as_its_gate_ran() {
    let w = World::new();
    w.working(CLAUDE, "a").await;
    w.done(&worker(&w.app).await, "factorium.toml", "[gate]\nfast = \"exit 1\"\n").await;
    w.reads(80, 90);
    let ticks = async {
        let mut t = w.tick_alone().await;
        while t.landed.is_empty() {
            tokio::time::sleep(crate::fixture::LOOK).await;
            t = w.tick_alone().await;
        }
        t
    };
    let t = tokio::time::timeout(STUCK, ticks).await.expect("the gate ends");
    let red = t.landed[0]["red"].as_str().unwrap();
    let reading = r#"{"cpu_busy":90,"load":80}"#;
    let said = format!(r#"the host as it ran: {{"end_load":{reading},"start_load":{reading}}}"#);
    assert!(red.contains(&said), "{red}");
}

/// Measured from `issue show --steps` over one day of the host: 2784 heavy
/// runs waited 212 s at the median, their starts on readings under every
/// bound, and nothing kept said what held them. Each run keeps how long the
/// queue held it under each kind of reason: here no room for its cost,
/// then the CPU past `cpu_busy_max`. Its row in `issue show --steps` answers both, and `spent`
/// sums them by reason beside by command.
#[tokio::test]
async fn a_command_held_for_room_then_by_the_cpu_keeps_each_kinds_ms() {
    use crate::fixture::POLL;
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    // Beside what runs, 70% of 18 cores: 3.6 free under the bound, for a cost of 4.
    w.running_on().await;
    w.reads(40, 70);
    let dir = w.dir.join("held");
    let line = w.holds(&dir);
    let cli = w.run();
    let body = async {
        let asleep = async || w.until(async || w.clock.asleep() == 1).await;
        asleep().await;
        // 10 s on, the CPU past `cpu_busy_max`: held by it for the next 20.5 s.
        w.reads(40, 99);
        w.clock.advance(10_000);
        asleep().await;
        w.clock.advance(20_000);
        asleep().await;
        w.reads(40, 60);
        w.clock.advance(POLL);
        until_file(&dir.join("started")).await;
        std::fs::write(dir.join("release"), "").unwrap();
    };
    let both = async { tokio::join!(cli.worker_exclusive(Some(id(&wk)), &dir, &line), body) };
    let (ran, ()) = tokio::time::timeout(STUCK, both).await.expect("it runs");
    assert_eq!(ran.unwrap()["ok"], true);

    let held = json!({ "room": 10_000, "cpu": 20_000 + POLL });
    let shown = w.app.issue_show_steps("web", 1).await.unwrap();
    let run = &shown["spent"]["attempts"][0]["steps"]["heavy"][0];
    assert_eq!(run["held"], held, "{run}");
    assert_eq!(run["queued_ms"], 30_000 + POLL, "{run}");
    let queued = w.app.spent_of(Some("web"), Some((1, 1)), None).await.unwrap()["split"]["heavy_queued"].clone();
    assert_eq!(queued["by_reason"], held, "{queued}");
    assert_eq!(queued["by"], json!({ "exclusive": 30_000 + POLL }), "{queued}");
}
