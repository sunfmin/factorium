//! Each bound of the host's readings at its edge: a reading at the bound
//! still has room, one past it does not.

use factorium::LineDir;
use factorium::host::{Proc, Reading};

use crate::fixture::{CLAUDE, GIB, World, worker};

fn cores() -> f64 {
    std::thread::available_parallelism().unwrap().get() as f64
}

/// Why a tick with `reading` holds the start, if it does.
async fn held(reading: Reading) -> Option<String> {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "a", "body", false, &[]).await.unwrap();
    *w.host.reading.lock().unwrap() = reading;
    w.tick().await.held
}

const ROOM: Reading = Reading {
    cpu_busy: 10,
    cpu_over_ms: 0,
    cores: 18,
    load: 0,
    memory_free: 60,
    memory_used_mib: 0,
    disk_free: 500 * GIB,
};

#[tokio::test]
async fn each_admission_bound_has_room_at_its_value_and_none_past_it() {
    // The defaults: disk 20 GiB, memory 15%.
    at_once!(
        async { assert_eq!(held(Reading { disk_free: 20 * GIB, ..ROOM }).await, None) },
        async {
            let disk = held(Reading { disk_free: 20 * GIB - 1, ..ROOM }).await.unwrap();
            assert_eq!(
                disk, "disk: 19.9 GiB free, under the floor of 20 GiB",
                "tenths cut, never rounded up to the floor"
            );
        },
        async { assert_eq!(held(Reading { memory_free: 15, ..ROOM }).await, None) },
        async {
            let memory = held(Reading { memory_free: 14, ..ROOM }).await.unwrap();
            assert_eq!(memory, "memory: 14% free, under 15%");
        },
    );
}

/// The heavy queue's own bound, the default: the CPU's 90%, and what it
/// leaves free in hundredths of a core. The load average bounds nothing.
#[test]
fn the_queue_s_cpu_bound_has_room_at_its_value_and_none_past_it() {
    use factorium_domain::heavy::Reading;
    use factorium_domain::start;
    let at = |cpu_busy| {
        let host = start::Reading {
            cpu_busy,
            load: 300,
            cores: 18,
            memory_free: 60,
            disk_free: 500 * GIB,
            ..Default::default()
        };
        Reading { host, ..Reading::default() }.room()
    };
    assert_eq!((at(20), at(90)), (Ok(1260), Ok(0)));
    assert_eq!(at(91).unwrap_err().1, "cpu: 91% busy, over 90%");
}

/// A build output in a landing's cache, as a gate leaves it.
fn built(w: &World) -> std::path::PathBuf {
    let target = w.data().cache(LineDir::Landing, "web-1", 0).join("target");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("out"), "built").unwrap();
    target
}

#[tokio::test]
async fn the_line_s_build_outputs_are_reclaimed_only_when_the_disk_is_under_its_floor() {
    let w = World::new();
    let target = built(&w);
    w.tick().await;
    assert!(target.exists(), "plenty of disk");
    w.host.reading.lock().unwrap().disk_free = 20 * GIB;
    w.tick().await;
    assert!(target.exists(), "at the floor");
    w.host.reading.lock().unwrap().disk_free = 19 * GIB;
    w.tick().await;
    assert!(!target.exists(), "under the floor");
}

/// The worker's status and why, after its processes held `procs` for longer
/// than `hot_for`.
async fn after_holding(procs: impl Fn(String) -> Vec<Proc>) -> (String, String) {
    let w = World::new();
    let tag = w.working(CLAUDE, "a").await["worker"].as_str().unwrap().to_string();
    *w.host.procs.lock().unwrap() = procs(tag);
    w.tick().await;
    w.advance(3);
    w.tick().await;
    let wk = worker(&w.app).await;
    (wk["status"].as_str().unwrap().into(), wk["why"].as_str().unwrap_or_default().into())
}

fn proc(tag: &str, cpu: f64, rss_kib: u64) -> Proc {
    Proc { pid: 77, ppid: 1, cpu, rss_kib, command: "cargo build".into(), worker: Some(tag.into()), ..Proc::default() }
}

#[tokio::test]
async fn a_worker_is_hot_only_past_each_of_its_shares() {
    // The defaults: 50% of the CPU, 16 GiB, 400 processes.
    let working = ("working".to_string(), String::new());
    let gib16 = 16 << 20;
    let many = |n: u64| move |t: String| (0..n).map(|i| Proc { pid: 1000 + i as u32, ..proc(&t, 0.0, 1) }).collect();
    at_once!(
        async { assert_eq!(after_holding(|t| vec![proc(&t, 50.0 * cores(), 10)]).await, working) },
        // Over, but not for long, it works on; held over, it is hot, with its processes' evidence.
        async {
            let w = World::new();
            let tag = w.working(CLAUDE, "a").await["worker"].as_str().unwrap().to_string();
            *w.host.procs.lock().unwrap() = vec![proc(&tag, 51.0 * cores(), 10)];
            w.tick().await;
            assert_eq!(worker(&w.app).await["status"], "working", "over, but not for long");
            w.advance(3);
            w.tick().await;
            let hot = worker(&w.app).await;
            let why = hot["why"].as_str().unwrap();
            assert!(hot["status"] == "waiting" && why.starts_with("hot: cpu 51% over its share of 50%"), "{why}");
            let evidence = std::path::PathBuf::from(why.rsplit("evidence in ").next().unwrap());
            assert!(std::fs::read_to_string(evidence).unwrap().contains("cargo build"), "its evidence: {why}");
        },
        async { assert_eq!(after_holding(|t| vec![proc(&t, 1.0, gib16)]).await, working) },
        async {
            let (status, why) = after_holding(|t| vec![proc(&t, 1.0, 2 * gib16)]).await;
            assert!(status == "waiting" && why.starts_with("hot: memory 32 GiB over 16 GiB"), "{why}");
        },
        async { assert_eq!(after_holding(many(400)).await, working) },
        async {
            let (status, why) = after_holding(many(402)).await;
            assert!(status == "waiting" && why.starts_with("hot: 402 processes, over 400"), "{why}");
        },
    );
}

#[tokio::test]
async fn a_worker_sent_back_to_work_is_hot_only_after_holding_over_again() {
    let w = World::new();
    let wk = w.working(CLAUDE, "a").await;
    let id = crate::fixture::id(&wk);
    *w.host.procs.lock().unwrap() = vec![proc(wk["worker"].as_str().unwrap(), 51.0 * cores(), 10)];
    w.tick().await;
    w.app.worker_escalate(id, "which API version?").await.unwrap();
    w.advance(3);
    w.app.watch_restart(id, "v2", false).await.unwrap();
    w.tick().await;
    assert_eq!(worker(&w.app).await["status"], "working", "its time over its share starts again");
    w.advance(3);
    w.tick().await;
    let wk = worker(&w.app).await;
    assert!(wk["status"] == "waiting" && wk["why"].as_str().unwrap().starts_with("hot: cpu 51%"), "{wk}");
}
