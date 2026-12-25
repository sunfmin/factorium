//! What a gate leaves in the host's shared temporary directory (ADR 0073): the run user's
//! entries read as it starts and as it ends; the new ones left are a finding and an issue of
//! its checkout naming their prefix, and doctor's disk line names the largest growth measured.

use factorium_host::fork::Alone as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

use factorium_domain::tmp::{Entry, Left, Leftovers, Run, SHOWN, left, maker, of, prefix, report};
use serde_json::Value;

use crate::fixture::{CLAUDE, GIB, STUCK, World, worker};

const TITLE: &str = "Gates and idle runs leave entries in the shared temporary directory";

/// A worker of `web` whose landing's fast gate runs `gate`, landed or red.
async fn landed(w: &World, gate: &str) {
    landed_declaring(w, "", gate).await;
}

/// As [`landed`], with `top` at the top of its factorium.toml.
async fn landed_declaring(w: &World, top: &str, gate: &str) {
    w.working(CLAUDE, "a").await;
    w.done(&worker(&w.app).await, "factorium.toml", &format!("{top}[gate]\nfast = \"{gate}\"\n")).await;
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
            assert!(said.iter().any(|c| c.contains("entries 2 as it started, 3 as it ended")), "{said:?}");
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
        async {
            // Beside web's gate, api's gate makes entries named for it, to remove them later:
            // they are not web's leftovers.
            let w = World::new();
            w.checkout("api").await;
            let tmp = w.dir.join("tmp");
            std::fs::create_dir_all(&tmp).unwrap();
            let made = ["api-test.Ab12Cd", "api.Xy34Zw"];
            let gate = made.map(|n| format!("mkdir {}/{n}", tmp.display())).join(" && ");
            landed(&w, &gate).await;
            assert!(filed(&w).await.is_empty(), "nothing of web's left: {:?}", filed(&w).await);
            assert!(w.finding("tmp:web").await.is_none(), "nor a finding");
        },
        async {
            // In its window another session `sample`s a process, and another checkout's gate, still
            // running (the host answers this process alive), makes an entry named with its pid.
            let w = World::new();
            let tmp = w.dir.join("tmp");
            std::fs::create_dir_all(&tmp).unwrap();
            let (dir, pid) = (tmp.display(), std::process::id());
            landed(
                &w,
                &format!(
                    "echo x > {dir}/factorium_2026-12-15_022718_v1ME.sample.txt && mktemp -d {dir}/other-gate.{pid}.XXXXXX"
                ),
            )
            .await;
            assert!(filed(&w).await.is_empty(), "neither is the gate's leftover");
            assert!(w.finding("tmp:web").await.is_none(), "nor a finding");
        },
        async {
            // While web's gate runs, this process, outside its tree, makes a file and a directory
            // no checkout's name nor prefix begins, and holds neither: nothing ties them to web.
            let w = World::new();
            let (tmp, held) = (w.dir.join("tmp"), w.dir.join("held"));
            std::fs::create_dir_all(&tmp).unwrap();
            let (file, dir) = (tmp.join("x"), tmp.join("warren-bundle.86163.planted"));
            let gate = w.holds(&held);
            let another = async {
                crate::fixture::until_file(&held.join("started")).await;
                std::fs::write(&file, "x").unwrap();
                std::fs::create_dir(&dir).unwrap();
                std::fs::write(dir.join("f"), "x").unwrap();
                std::fs::write(held.join("release"), "").unwrap();
            };
            tokio::join!(landed(&w, &gate), another);
            assert!(file.exists() && dir.exists(), "both were there as the gate ended");
            assert!(filed(&w).await.is_empty(), "neither is tied to web's gate: {:?}", filed(&w).await);
            assert!(w.finding("tmp:web").await.is_none(), "nor a finding");
        },
        async {
            // A prefix web declares ties an entry to its run as its name does.
            let w = World::new();
            let tmp = w.dir.join("tmp");
            std::fs::create_dir_all(&tmp).unwrap();
            let gate = format!("mkdir {0}/wb-gate.Ab12Cd {0}/bk-gate.Ab12Cd", tmp.display());
            landed_declaring(&w, "tmp_prefixes = [\"wb-\"]\n", &gate).await;
            let issues = filed(&w).await;
            assert_eq!(issues.len(), 1, "{issues:?}");
            let shown = w.app.issue_show("web", issues[0]["number"].as_u64().unwrap()).await.unwrap();
            let body = shown["body"].as_str().unwrap();
            assert!(body.contains("/wb-gate.* 1 entries") && !body.contains("bk-gate"), "{body}");
            assert!(body.contains("`factorium doctor --help`"), "{body}");
        },
    );
}

/// A worker's script beside a gate of its own checkout copied the gate's naming: its scratch
/// directory, a Postgres running in it, was charged to the gate, and removed by its own trap later.
#[tokio::test]
async fn an_entry_a_live_process_outside_the_gate_holds_is_not_its_leftover_and_one_its_own_daemon_holds_is() {
    at_once!(
        async {
            let w = World::new();
            std::fs::create_dir_all(w.dir.join("tmp")).unwrap();
            let dir = w.dir.display();
            // Another worker's command, running before the gate: once the gate runs it makes its
            // entry and works in it, and the gate ends only then.
            let [runs, gate, other] = ["runs", "gate", "other"].map(|d| w.dir.join(d));
            let script = format!(
                "({}) && cd $(mktemp -d {dir}/tmp/web-test.XXXXXX) && touch {}/release && {}",
                w.holds(&runs),
                gate.display(),
                w.holds(&other)
            );
            let mut command = std::process::Command::new("sh").args(["-c", &script]).spawn_alone().unwrap();
            let pid = command.id();
            holding(&w, move || pid);
            landed(&w, &format!("touch {}/release; {}", runs.display(), w.holds(&gate))).await;
            assert_eq!(std::fs::read_dir(w.dir.join("tmp")).unwrap().count(), 1, "the entry is still there");
            assert!(command.try_wait().unwrap().is_none(), "and the command that made it still runs");
            assert!(filed(&w).await.is_empty(), "the gate left nothing: {:?}", filed(&w).await);
            assert!(w.finding("tmp:web").await.is_none(), "nor a finding");
            std::fs::write(other.join("release"), "").unwrap();
            command.wait().unwrap();
        },
        async {
            let w = World::new();
            std::fs::create_dir_all(w.dir.join("tmp")).unwrap();
            let dir = w.dir.display();
            let daemon = w.dir.join("daemon");
            let held = w.holds(&daemon);
            let pid = daemon.join("pid");
            let at = pid.clone();
            holding(&w, move || std::fs::read_to_string(&at).unwrap().trim().parse().unwrap());
            landed(
                &w,
                &format!(
                    "cd $(mktemp -d {dir}/tmp/web-test.XXXXXX) && {{ ({held}) > log 2>&1 & echo $! > {pid}; }}",
                    pid = pid.display()
                ),
            )
            .await;
            crate::fixture::until_file(&daemon.join("started")).await;
            assert_eq!(filed(&w).await.len(), 1, "what the gate's own daemon holds is the gate's");
        },
    );
}

/// A worker's script beside a gate made its entry, was still running as the gate ended, and ended
/// while the holders were read: its entry was charged to the gate.
#[tokio::test]
async fn an_entry_whose_maker_ends_while_the_holders_are_read_is_no_leftover_and_one_ended_before_is() {
    const MAKER: u32 = 999_999_998;
    let gate = |w: &World| {
        let tmp = w.dir.join("tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        // The second, no checkout's, has the holders read whatever becomes of the first.
        format!("mkdir {0}/web-x.{MAKER}.Ab12Cd {0}/other.Ab12Cd", tmp.display())
    };
    at_once!(
        async {
            let w = World::new();
            w.host.running.lock().unwrap().push(MAKER);
            let host = Arc::downgrade(&w.host);
            *w.host.holders.lock().unwrap() = Some(Arc::new(move || {
                host.upgrade().unwrap().running.lock().unwrap().clear();
                Ok(Vec::new())
            }));
            landed(&w, &gate(&w)).await;
            assert!(filed(&w).await.is_empty(), "its maker ran as the gate ended: {:?}", filed(&w).await);
            assert!(w.finding("tmp:web").await.is_none(), "nor a finding");
            assert!(w.host.running.lock().unwrap().is_empty(), "the holders were read, the maker gone by then");
        },
        async {
            let w = World::new();
            landed(&w, &gate(&w)).await;
            assert_eq!(filed(&w).await.len(), 1, "its maker had ended before the gate did");
            assert!(w.finding("tmp:web").await.is_some(), "and a finding");
        },
    );
}

/// Every entry of `w`'s shared temporary directory is held by the process `by` answers.
fn holding(w: &World, by: impl Fn() -> u32 + Send + Sync + 'static) {
    let tmp = w.dir.join("tmp");
    *w.host.holders.lock().unwrap() = Some(Arc::new(move || {
        let names = std::fs::read_dir(&tmp).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap());
        Ok(names.map(|name| (by(), name)).collect())
    }));
}

/// On a host at load 258 `lsof` passed its limit: who holds what is unknown then, not "nobody", so
/// the run is charged with nothing, and one finding says it was not judged, and why.
#[tokio::test]
async fn a_run_whose_entries_holders_cannot_be_read_is_charged_with_nothing_and_said_once_not_judged() {
    at_once!(async {
        let w = World::new();
        let tmp = w.dir.join("tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        *w.host.holders.lock().unwrap() = Some(Arc::new(|| Err("lsof did not answer within 120 s".into())));
        // The second is no checkout's, whoever holds it.
        let gate = format!("mktemp -d {0}/web-test.XXXXXX && mktemp -d {0}/other.XXXXXX", tmp.display());
        landed(&w, &gate).await;
        assert!(filed(&w).await.is_empty(), "unknown is not nobody: {:?}", filed(&w).await);
        w.app.issue_add("web", "b", "body", false, &[]).await.unwrap();
        w.tick().await;
        w.done(&worker(&w.app).await, "b", "x").await;
        lands(&w).await;
        assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 4, "both runs left theirs");

        assert!(filed(&w).await.is_empty(), "nor the second: {:?}", filed(&w).await);
        assert!(w.finding("tmp:web").await.is_none(), "nor is it what web's runs left");
        let said = w.findings().await;
        let said: Vec<&Value> = said.iter().filter(|f| f["key"].as_str().unwrap().starts_with("tmp:")).collect();
        assert_eq!(said.len(), 1, "said once for both runs: {said:?}");
        assert_eq!((&said[0]["key"], &said[0]["quiet"]), (&"tmp:unjudged:web".into(), &true.into()));
        let what = said[0]["what"].as_str().unwrap();
        assert!(what.contains("fast gate of web") && what.contains("lsof did not answer within 120 s"), "{what}");
        assert!(what.contains("/web-test.* 1 entries") && !what.contains("/other."), "{what}");

        // Nor is it growth measured.
        w.host.reading.lock().unwrap().disk_free = 13 * GIB;
        w.checkout("api").await;
        w.app.issue_add("api", "c", "body", false, &[]).await.unwrap();
        let d = w.doctor().await;
        assert_eq!(d["unstarted"][0], "disk: 13.0 GiB free, under the floor of 20 GiB", "{d}");
    });
}

/// How long a run's read of the directory is held at most: a tick that took as long waited for it.
const HELD: Duration = Duration::from_secs(10);

/// Sizing each new entry as a run ends took 218 s on a large new tree (daemon.log, 2026-12-15
/// 17:23:31Z), and the read before a gate's first step 151 s (04:28:43Z); the tick that waited for
/// either held up every line, and doctor called the daemon hung. Both reads are the run's own: no
/// tick waits for them, and what the run left is filed once they end.
#[tokio::test]
async fn a_slow_read_of_the_directory_as_a_gate_starts_or_ends_holds_up_no_tick() {
    at_once!(async {
        let w = World::new();
        // The run's reads so far, and how many of them may end: the first before its first step
        // starts, the second, which sizes each new entry, after its last.
        let (reads, may_end) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (r, m) = (reads.clone(), may_end.clone());
        *w.host.reading_tmp.lock().unwrap() = Some(Arc::new(move || {
            let (from, nth) = (Instant::now(), r.fetch_add(1, SeqCst) + 1);
            while nth > m.load(SeqCst) && from.elapsed() < HELD {
                std::thread::sleep(crate::fixture::LOOK);
            }
        }));
        let tmp = w.dir.join("tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        let gate = format!("d=$(mktemp -d {}/web-test.XXXXXX) && echo x > $d/f", tmp.display());
        w.working(CLAUDE, "a").await;
        w.done(&worker(&w.app).await, "factorium.toml", &format!("[gate]\nfast = \"{gate}\"\n")).await;

        for nth in [1, 2] {
            // Ticks until the run is at its `nth` read, held, and three more.
            crate::fixture::bounded("the gate's read", async {
                let mut after = 0;
                while after < 3 {
                    let from = Instant::now();
                    let t = w.tick_alone().await;
                    assert!(from.elapsed() < HELD, "a tick waited for read {nth}: {:?}", from.elapsed());
                    assert!(t.landed.is_empty(), "the gate's end is its second read's, at {nth}: {:?}", t.landed);
                    if reads.load(SeqCst) >= nth {
                        after += 1;
                    }
                    tokio::time::sleep(crate::fixture::LOOK).await;
                }
            })
            .await;
            may_end.store(nth, SeqCst);
        }
        lands(&w).await;
        let issues = filed(&w).await;
        assert_eq!(issues.len(), 1, "what the gate left is filed once its read ends: {issues:?}");
    });
}

#[test]
fn an_entry_is_a_checkouts_by_its_name_or_a_prefix_it_declares() {
    let listed = ["tide", "tide-cli", "tide-xcode"];
    let named = |name, checkout| of(name, checkout, &[], &listed);
    assert!(named("tide-cli-x.Ab12Cd", "tide-cli"), "its own, the longest name");
    assert!(named("tide-x.Ab12Cd", "tide") && named("tide.Ab12Cd", "tide") && named("tide_x", "tide"));
    assert!(!named("tide-xcode-hostbuild.1.Ab", "tide-cli"), "another's");
    assert!(!named("tide-xcode-hostbuild.1.Ab", "tide"), "another's, whose name is the longer");
    assert!(!named("tidelike.Ab12Cd", "tide"), "no separator after the name");
    assert!(!named("sccacheoluw49", "tide-cli"), "no checkout's");
    let declared = ["td-".to_string(), String::new()];
    assert!(of("td-gate.Ab12Cd", "tide-cli", &declared, &listed), "a prefix it declares");
    assert!(!of("sccacheoluw49", "tide-cli", &declared, &listed), "an empty prefix declares none");
}

#[test]
fn a_prefix_is_the_name_short_of_its_random_tail() {
    assert_eq!(prefix("tide-xcode-project.Ab12Cd"), "tide-xcode-project.");
    assert_eq!(prefix("mattpocock-cli-x7Yq9Z"), "mattpocock-cli-");
    assert_eq!(prefix(".tmpAb12Cd"), ".tmp");
    assert_eq!(prefix("tmp.ABCDEF1234"), "tmp.");
    assert_eq!(prefix("a.txt"), "a.txt");
    assert_eq!(prefix("web.a+b+c"), "web");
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
fn a_report_sample_or_spindump_writes_of_any_process_is_no_runs_leftover() {
    // The watch's `sample` of the daemon, written to /tmp in the window of a gate of another repo.
    for name in [
        "factorium_2026-12-15_022718_v1ME.sample.txt",
        "bash_2026-12-14_185759_sRtL.sample.txt",
        "ruby_812.spindump.txt",
        "spindump.txt",
    ] {
        assert!(report(name), "{name}");
    }
    for name in [
        "web.sample.txt",
        "web_2026-12-15_0227_v1ME.sample.txt",
        "x_2026-1-15_022718_v1ME.sample.txt",
        "web_2026-12-15_022718_.sample.txt",
        "web_2026-12-15_022718_v1-ME.sample.txt",
        ".spindump.txt",
        "web-test.Ab12Cd",
    ] {
        assert!(!report(name), "{name}");
    }
    let new = [
        Entry { name: "factorium_2026-12-15_022718_v1ME.sample.txt".into(), bytes: 198 << 10 },
        Entry { name: "web.Zz11Yy".into(), bytes: 1 << 10 },
    ];
    assert_eq!(
        left("/private/tmp", &new).iter().map(Left::line).collect::<Vec<_>>(),
        ["/private/tmp/web.* 1 entries, 1.0 KiB"]
    );
    assert!(left("/private/tmp", &new[..1]).is_empty(), "a report alone files nothing");
}

#[test]
fn an_entrys_maker_is_the_pid_its_name_carries() {
    assert_eq!(maker("tide-xcode-hostbuild.78175.Ab12Cd"), Some(78175));
    for name in ["web-test.Ab12Cd", "web.12x.Ab12", "web..Ab12", "78175.Ab12Cd", "a.99999999999.b"] {
        assert_eq!(maker(name), None, "{name}");
    }
}

#[test]
fn growth_sums_the_runs_of_the_last_two_days_and_the_disk_line_names_the_largest() {
    let run = |checkout: &str, what: &str, at, bytes| Run {
        checkout: checkout.into(),
        what: what.into(),
        at,
        left: vec![Left { pattern: format!("/private/tmp/{checkout}.*"), entries: 1, bytes }],
        ..Run::default()
    };
    let unjudged = |checkout: &str, what: &str, at| Run {
        unjudged: Some("lsof timed out".into()),
        ..run(checkout, what, at, 1 << 20)
    };
    let s = Leftovers {
        runs: vec![
            // At the exact SHOWN boundary (now - at == SHOWN): excluded from both growth and unjudged.
            run("old", "old gate", 2, 9 << 30),
            unjudged("stale", "stale unjudged", 2),
            run("web", "first gate of web", SHOWN, 1 << 30),
            run("web", "last gate of web", SHOWN + 1, 1 << 30),
            unjudged("web", "unjudged of web", SHOWN + 1),
            run("cli", "gate of cli", SHOWN, 1 << 20),
        ],
    };
    let disk = s.beside_disk("disk: 13.1 GiB free, under the floor of 20 GiB", SHOWN + 2);
    assert_eq!(
        disk,
        "disk: 13.1 GiB free, under the floor of 20 GiB; the largest growth measured: web's runs left \
         /private/tmp/web.* 2 entries, 2.0 GiB"
    );
    let mut f = Vec::new();
    s.findings(SHOWN + 2, |_| true, &mut f);
    assert_eq!(f.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["tmp:cli", "tmp:web", "tmp:unjudged:web"]);
    let mut only_cli = Vec::new();
    s.findings(SHOWN + 2, |c| c == "cli", &mut only_cli);
    assert_eq!(only_cli.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["tmp:cli"]);
    assert!(f[0].what.contains("the last: `gate of cli` left "), "{}", f[0].what);
    assert!(f[1].what.contains("the last: `last gate of web` left "), "{}", f[1].what);
    assert!(f[2].what.contains("`unjudged of web` ended beside new "), "{}", f[2].what);
    assert_eq!(Leftovers::default().beside_disk("disk", 0), "disk");
}
