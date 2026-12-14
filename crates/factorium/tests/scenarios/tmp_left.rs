//! What a gate leaves in the host's shared temporary directory (ADR 0073): the run user's
//! entries read as it starts and as it ends; the new ones left are a finding and an issue of
//! its checkout naming their prefix, and doctor's disk line names the largest growth measured.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

use factorium_domain::tmp::{Entry, Left, Leftovers, Run, SHOWN, left, prefix};
use serde_json::Value;

use crate::fixture::{CLAUDE, GIB, STUCK, World, worker};

const TITLE: &str = "Gates and idle runs leave entries in the shared temporary directory";

/// A worker of `web` whose landing's fast gate runs `gate`, landed or red.
async fn landed(w: &World, gate: &str) {
    w.working(CLAUDE, "a").await;
    w.done(&worker(&w.app).await, "factorium.toml", &format!("[gate]\nfast = \"{gate}\"\n")).await;
    lands(w).await;
}

/// Ticks until a landing ends, landed or red.
async fn lands(w: &World) {
    let ticks = async {
        while w.tick_alone().await.landed.is_empty() {
            tokio::time::sleep(crate::fixture::LOOK).await;
        }
    };
    tokio::time::timeout(STUCK, ticks).await.expect("the gate ends");
}

/// `web`'s open issues titled [`TITLE`].
async fn filed(w: &World) -> Vec<Value> {
    let all = w.app.issue_list(Some("web"), false).await.unwrap();
    all.as_array().unwrap().iter().filter(|i| i["title"] == TITLE).cloned().collect()
}

#[tokio::test]
async fn a_gate_that_leaves_an_entry_files_one_issue_naming_its_prefix_and_a_clean_gate_none() {
    at_once!(
        async {
            let w = World::new();
            let tmp = w.dir.join("tmp");
            std::fs::create_dir_all(tmp.join("there-before.Ab12Cd")).unwrap();
            // Each run makes a new one, a file in it.
            landed(&w, &format!("d=$(mktemp -d {}/web-test.XXXXXX) && echo x > $d/f", tmp.display())).await;
            let pattern = format!("{}/web-test.*", tmp.display());

            let issues = filed(&w).await;
            assert_eq!(issues.len(), 1, "{issues:?}");
            let shown = w.app.issue_show("web", issues[0]["number"].as_u64().unwrap()).await.unwrap();
            let body = shown["body"].as_str().unwrap();
            assert!(body.contains(&format!("{pattern} 1 entries")), "{body}");
            assert!(!body.contains("there-before"), "an entry from before the run is not its: {body}");

            let found = w.finding("tmp:web").await.expect("a finding of what web's gate left");
            assert!(found["what"].as_str().unwrap().contains(&pattern), "{found}");
            assert_eq!(found["quiet"], true, "its issue carries the work: {found}");
            assert_eq!(w.findings().await.iter().filter(|f| f["key"].as_str().unwrap().starts_with("tmp:")).count(), 1);

            // With the disk under its floor, doctor's line of it names the largest growth measured.
            // An issue of another checkout, which web's own worker cannot hold back, waits for it.
            w.checkout("api").await;
            w.app.issue_add("api", "b", "body", false, &[]).await.unwrap();
            w.host.reading.lock().unwrap().disk_free = 13 * GIB;
            let d = w.doctor().await;
            let disk = d["unstarted"][0].as_str().unwrap_or_else(|| panic!("{d}"));
            assert!(
                disk.starts_with(&format!(
                    "disk: 13.0 GiB free, under the floor of 20 GiB; the largest growth measured: web's runs left \
                     {pattern} 1 entries, "
                )),
                "{d}"
            );

            // A later run that leaves some again is a comment on the one open issue.
            let n = issues[0]["number"].as_u64().unwrap();
            w.done(&w.worker_on("web", n).await, "b", "x").await;
            lands(&w).await;
            let said: Vec<String> = w.comments("web", n).await.iter().map(|c| c["text"].to_string()).collect();
            assert!(
                said.iter().any(|c| c.contains(&format!("Again: `fast gate of web` left {pattern} 1 entries"))),
                "{said:?}"
            );
            let all = w.app.issue_list(Some("web"), true).await.unwrap();
            let titled = all.as_array().unwrap().iter().filter(|i| i["title"] == TITLE).count();
            assert_eq!(titled, 1, "no second issue, its landing closed or not: {all}");
        },
        async {
            let w = World::new();
            landed(&w, "true").await;
            assert!(filed(&w).await.is_empty(), "a clean gate files nothing");
            assert!(w.finding("tmp:web").await.is_none(), "nor is it a finding");
            w.checkout("api").await;
            w.app.issue_add("api", "b", "body", false, &[]).await.unwrap();
            w.host.reading.lock().unwrap().disk_free = 13 * GIB;
            let d = w.doctor().await;
            assert_eq!(d["unstarted"][0], "disk: 13.0 GiB free, under the floor of 20 GiB", "nothing measured: {d}");
        },
    );
}

/// How long the read of the directory as a run ends is held: a tick that took as long waited for it.
const HELD: Duration = Duration::from_secs(3);

/// Sizing each new entry as a run ends took 218 s on a large new tree (daemon.log, 2026-12-15
/// 17:23:31Z); the tick that waited for it held up every line, and doctor called the daemon hung.
/// Both reads are the run's own: no tick waits for them, and what the run left is filed once they
/// end.
#[tokio::test]
async fn a_slow_read_of_the_directory_as_a_gate_ends_holds_up_no_tick() {
    at_once!(async {
        let w = World::new();
        let (reads, held) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(true)));
        let (r, h) = (reads.clone(), held.clone());
        // The second read, the one that sizes each new entry, takes until released.
        *w.host.reading_tmp.lock().unwrap() = Some(Arc::new(move || {
            let from = Instant::now();
            if r.fetch_add(1, SeqCst) >= 1 {
                while h.load(SeqCst) && from.elapsed() < HELD {
                    std::thread::sleep(crate::fixture::LOOK);
                }
            }
        }));
        let tmp = w.dir.join("tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        let gate = format!("d=$(mktemp -d {}/web-test.XXXXXX) && echo x > $d/f", tmp.display());
        w.working(CLAUDE, "a").await;
        w.done(&worker(&w.app).await, "factorium.toml", &format!("[gate]\nfast = \"{gate}\"\n")).await;

        // Ticks while the gate runs and its end's read is held, and three more.
        crate::fixture::bounded("the read as the gate ends", async {
            let mut after = 0;
            while after < 3 {
                let from = Instant::now();
                let t = w.tick_alone().await;
                assert!(from.elapsed() < HELD, "a tick waited for the read of the directory: {:?}", from.elapsed());
                assert!(
                    t.landed.is_empty(),
                    "the gate's end is its read's, {} reads: {:?}",
                    reads.load(SeqCst),
                    t.landed
                );
                if reads.load(SeqCst) >= 2 {
                    after += 1;
                }
                tokio::time::sleep(crate::fixture::LOOK).await;
            }
        })
        .await;
        held.store(false, SeqCst);
        lands(&w).await;
        let issues = filed(&w).await;
        assert_eq!(issues.len(), 1, "what the gate left is filed once its read ends: {issues:?}");
    });
}

#[test]
fn a_prefix_is_the_name_short_of_its_random_tail() {
    assert_eq!(prefix("tide-xcode-project.Ab12Cd"), "tide-xcode-project.");
    assert_eq!(prefix("mattpocock-cli-x7Yq9Z"), "mattpocock-cli-");
    assert_eq!(prefix(".tmpAb12Cd"), ".tmp");
    assert_eq!(prefix("tmp.ABCDEF1234"), "tmp.");
    assert_eq!(prefix("lock"), "lock");
}

#[test]
fn a_run_left_the_new_entries_by_prefix_the_largest_first() {
    let after = [
        Entry { name: "web.Zz11Yy".into(), bytes: 1 << 20 },
        Entry { name: "web.Qq22Rr".into(), bytes: 1 << 20 },
        Entry { name: "cli-Pp33Ss".into(), bytes: 3 << 20 },
    ];
    let by = left("/private/tmp/", &after);
    assert_eq!(
        by.iter().map(Left::line).collect::<Vec<_>>(),
        ["/private/tmp/cli-* 1 entries, 3.0 MiB", "/private/tmp/web.* 2 entries, 2.0 MiB"]
    );
    assert!(left("/private/tmp", &[]).is_empty());
}

#[test]
fn growth_sums_the_runs_of_the_last_two_days_and_the_disk_line_names_the_largest() {
    let run = |checkout: &str, at, bytes| Run {
        checkout: checkout.into(),
        at,
        left: vec![Left { pattern: format!("/private/tmp/{checkout}.*"), entries: 1, bytes }],
        ..Run::default()
    };
    let s = Leftovers {
        runs: vec![
            run("old", 0, 9 << 30),
            run("web", SHOWN, 1 << 30),
            run("web", SHOWN + 1, 1 << 30),
            run("cli", SHOWN, 1 << 20),
        ],
    };
    let disk = s.beside_disk("disk: 13.1 GiB free, under the floor of 20 GiB", SHOWN + 2);
    assert_eq!(
        disk,
        "disk: 13.1 GiB free, under the floor of 20 GiB; the largest growth measured: web's runs left \
         /private/tmp/web.* 2 entries, 2.0 GiB"
    );
    let mut f = Vec::new();
    s.findings(SHOWN + 2, &mut f);
    assert_eq!(f.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["tmp:cli", "tmp:web"]);
    assert_eq!(Leftovers::default().beside_disk("disk", 0), "disk");
}
