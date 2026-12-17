//! A landing's fast gate in the heavy-command queue (docs/adr/0010-admission-and-the-heavy-queue.md): it goes
//! ahead of workers' and programs' waiting entries that are not urgent,
//! behind a line move past its bound and an urgent issue's entry, oldest
//! first among landings' gates; a running entry is never cut short for it.
//! One that has waited `landing_first_bound` goes oldest first with them
//! (docs/adr/0060-no-command-waits-behind-landings-past-five-minutes.md).

use crate::fixture::WorkerCommands;
use factorium_domain::declared::Kind;
use factorium_domain::heavy::queue::{self, Order};
use factorium_domain::heavy::{Ask, Asker, Entry, LineJob, Queue};
use factum::Uuid;
use serde_json::Value;

use crate::fixture::{LOOK, POLL, STUCK, World, id, room};

const MIN: i64 = 60_000;
const ORDER: Order = Order { starve: 240 * MIN, default: 30 * MIN, landing_first: 5 * MIN };

fn entry(n: u128, what: &str, queued_at: i64, f: impl FnOnce(&mut Ask)) -> Entry {
    let mut ask = Ask { id: Uuid::from_u128(n), what: what.into(), ..Ask::default() };
    f(&mut ask);
    Entry { ask, queued_at, ..Entry::default() }
}

/// A worker's waiting entry `n`, queued at `queued_at`.
fn workers(n: u128, queued_at: i64, urgent: bool) -> Entry {
    let worker = Asker::Worker { worker: Some(Uuid::from_u128(100 + n)), gate: false };
    entry(n, &n.to_string(), queued_at, |a| (a.asker, a.urgent) = (worker, urgent))
}

/// The fast gate of `checkout`'s landing of a worker, queued at `queued_at`.
fn landing(n: u128, checkout: &str, queued_at: i64) -> Entry {
    let asker = Asker::Landing { checkout: checkout.into(), worker: Uuid::from_u128(100 + n), bound_at: None };
    entry(n, &format!("fast gate of {checkout}"), queued_at, |a| a.asker = asker)
}

/// A line move past its bound: a promotion's slow gate.
fn overdue(n: u128, queued_at: i64) -> Entry {
    let asker = Asker::Line { checkout: "web".into(), job: LineJob::Gate(Kind::Slow), bound_at: Some(0) };
    entry(n, "slow gate of web", queued_at, |a| a.asker = asker)
}

fn ids(line: Vec<&Entry>) -> Vec<u128> {
    line.iter().map(|e| e.ask.id.as_u128()).collect()
}

#[test]
fn the_line_ranks_past_its_bound_then_urgent_then_a_landings_gate_then_the_rest() {
    let slow = entry(7, "slow gate of api", MIN / 2, |_| {});
    let (rest, later) = (workers(1, 0, false), workers(2, MIN, false));
    let (web, api) = (landing(3, "web", 2 * MIN), landing(6, "api", 5 * MIN / 2));
    let (urgent, late) = (workers(4, 3 * MIN, true), overdue(5, 4 * MIN));
    let entries = vec![rest, later, web.clone(), urgent, late, api, slow];
    // Among landings' gates, oldest first; a slow gate not past its bound keeps its own place.
    assert_eq!(ids(queue::line(&entries, 5 * MIN, ORDER)), [5, 4, 3, 6, 1, 7, 2]);
    // A landing's gate queued before them all still goes behind the move past its bound and the urgent one.
    let first = Entry { queued_at: -MIN, ..web };
    let entries: Vec<_> =
        entries.into_iter().map(|e| if e.ask.id == first.ask.id { first.clone() } else { e }).collect();
    assert_eq!(ids(queue::line(&entries, 5 * MIN, ORDER)), [5, 4, 3, 6, 1, 7, 2]);
    // An urgent landing's gate ranks as urgent: among the urgent, the ordinary order.
    let entries: Vec<_> = entries
        .into_iter()
        .map(|e| if e.ask.id.as_u128() == 6 { Entry { ask: Ask { urgent: true, ..e.ask }, ..e } } else { e })
        .collect();
    assert_eq!(ids(queue::line(&entries, 5 * MIN, ORDER)), [5, 6, 4, 3, 1, 7, 2]);
}

#[test]
fn a_landings_gate_queued_after_workers_starts_next_behind_an_urgent_entry_and_a_move_past_its_bound() {
    let (a, b, gate) = (workers(1, 0, false), workers(2, MIN, false), landing(3, "web", 2 * MIN));
    let q = Queue { entries: vec![a.clone(), b, gate.clone()], ..Queue::default() };
    let now = 3 * MIN;
    assert_eq!(q.may_start(gate.ask.id, &room(now, u64::MAX), now), Ok(()));
    assert_eq!(
        q.may_start(a.ask.id, &room(now, u64::MAX), now).unwrap_err(),
        "waits for host behind `fast gate of web`, a landing's gate, until it has waited 5 min"
    );
    let whys: Vec<_> = q.resources(now, ORDER, &Default::default())[0].waiting.iter().map(|h| h.why.clone()).collect();
    assert_eq!(whys[0], None, "{whys:?}");
    assert_eq!(whys[1].as_deref(), Some("behind `fast gate of web`, a landing's gate, until it has waited 5 min"));
    // A running entry is never cut short for it.
    let running = Entry { started_at: Some(0), ..workers(8, 0, false) };
    let busy = Queue { entries: [q.entries.clone(), vec![running.clone()]].concat(), ..Queue::default() };
    assert_eq!(busy.ends(running.ask.id, now, i64::MAX, false, &room(now, u64::MAX)), None);
    // An urgent worker's entry and a line move past its bound go ahead of it.
    let (urgent, late) = (workers(4, 4 * MIN, true), overdue(5, 4 * MIN));
    let q = Queue { entries: [q.entries.clone(), vec![urgent.clone(), late.clone()]].concat(), ..Queue::default() };
    let now = 5 * MIN;
    assert_eq!(q.may_start(late.ask.id, &room(now, u64::MAX), now), Ok(()));
    let without =
        |id: Uuid| Queue { entries: q.entries.iter().filter(|e| e.ask.id != id).cloned().collect(), ..q.clone() };
    assert_eq!(without(late.ask.id).may_start(urgent.ask.id, &room(now, u64::MAX), now), Ok(()));
    assert_eq!(
        q.may_start(gate.ask.id, &room(now, u64::MAX), now).unwrap_err(),
        "waits for host behind `slow gate of web`, a line move past its bound"
    );
    let whys: Vec<_> = without(late.ask.id).resources(now, ORDER, &Default::default())[0]
        .waiting
        .iter()
        .map(|h| h.why.clone())
        .collect();
    assert_eq!(whys[1].as_deref(), Some("behind `4`, an urgent issue's"), "{whys:?}");
}

#[test]
fn a_workers_entry_waiting_past_the_landing_first_bound_starts_before_a_landings_gate_queued_after_it() {
    let s = 1000;
    let now = 10 * MIN;
    let (old, young) = (workers(1, now - 301 * s, false), workers(2, now - 200 * s, false));
    let (before, after) = (landing(3, "web", now - 400 * s), landing(4, "api", now - 100 * s));
    // Queued 301 s ago: oldest first with the landings' gates; 200 s ago: behind them all.
    let entries = vec![young.clone(), old.clone(), after.clone()];
    assert_eq!(ids(queue::line(&entries, now, ORDER)), [1, 4, 2]);
    let whys = |entries: &[Entry]| -> Vec<Option<String>> {
        let q = Queue { entries: entries.to_vec(), ..Queue::default() };
        q.resources(now, ORDER, &Default::default())[0].waiting.iter().map(|h| h.why.clone()).collect()
    };
    let said = whys(&entries);
    assert_eq!(said[1].as_deref(), Some("behind `1`, waiting past the landing-first bound"), "{said:?}");
    let entries = vec![young, old.clone(), after, before];
    assert_eq!(ids(queue::line(&entries, now, ORDER)), [3, 1, 4, 2]);
    let said = whys(&entries);
    let landing = "behind `fast gate of web`, a landing's gate, until it has waited 5 min";
    assert_eq!(said[3].as_deref(), Some(landing), "{said:?}");
    let q = Queue { entries: entries.clone(), ..Queue::default() };
    let without = Queue { entries: entries.into_iter().filter(|e| e.ask.id.as_u128() != 3).collect(), ..q };
    assert_eq!(without.may_start(old.ask.id, &room(now, u64::MAX), now), Ok(()));
    // An urgent entry and a line move past its bound still go ahead of it.
    let (urgent, late) = (workers(5, now - MIN, true), overdue(6, now - MIN));
    let entries = [without.entries, vec![urgent, late]].concat();
    assert_eq!(ids(queue::line(&entries, now, ORDER)), [6, 5, 1, 4, 2]);
}

/// The host's queue as doctor shows it: each waiting entry's `what` and `why`.
async fn host_waiting(w: &World) -> Vec<(String, Value)> {
    let r = w.doctor().await["resources"].clone();
    let host = r.as_array().unwrap().iter().find(|r| r["name"] == "host").cloned().unwrap();
    let waiting = host["waiting"].as_array().cloned().unwrap_or_default();
    waiting.iter().map(|h| (h["what"].as_str().unwrap().to_string(), h["why"].clone())).collect()
}

#[tokio::test]
async fn a_landings_gate_starts_ahead_of_a_workers_command_that_waited_longer() {
    let w = World::new();
    w.two_at_work().await;
    let one = id(&w.worker_on("web", 1).await);
    // The worker's command fails unless the landing's gate ran before it.
    let gated = w.dir.join("gated");
    let toml = format!("[gate]\nfast = \"touch {}\"\n", gated.display());
    let line = format!("test -e {}", gated.display());
    let cli = w.run();
    let mut first = std::pin::pin!(cli.worker_exclusive(Some(one), &w.dir, &line));
    w.while_busy(async {
        tokio::select! { _ = &mut first => panic!("it ran beside a busy host"), () = w.until_queued(&line) => {} }
        w.clock.advance(1_000);
        let lands = async {
            w.done(&w.worker_on("web", 2).await, "factorium.toml", &toml).await;
            assert!(w.tick().await.landed.is_empty(), "the landing waits its turn");
            let waiting = host_waiting(&w).await;
            assert_eq!(waiting[0], ("fast gate of web".to_string(), Value::Null), "{waiting:?}");
            let why = "behind `fast gate of web`, a landing's gate, until it has waited 5 min";
            assert_eq!(waiting[1], (line.clone(), Value::from(why)), "{waiting:?}");
        };
        tokio::select! { _ = &mut first => panic!("it ran beside a busy host"), () = lands => {} }
    })
    .await;
    // Still no room beside what runs: with nothing running, only the first of the line starts.
    w.host.reading.lock().unwrap().cpu_busy = 99;
    let landed = async {
        let t = w.tick().await;
        assert!(t.landed.iter().any(|l| l["landed"] == "web#2"), "{:?}", t.landed);
    };
    let ran = async {
        let polls = async {
            loop {
                tokio::time::sleep(LOOK).await;
                w.clock.advance(POLL);
            }
        };
        tokio::select! { r = &mut first => r, () = polls => unreachable!() }
    };
    let ((), ran) = tokio::time::timeout(STUCK, async { tokio::join!(landed, ran) }).await.expect("both go");
    assert_eq!(ran.unwrap()["ok"], true, "the landing's gate ran first");
}
