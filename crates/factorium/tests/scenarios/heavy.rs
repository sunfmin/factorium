//! The heavy queue's resources and the line's moves, by the domain's rule
//! alone (factorium#304: once a never-built unit test of `heavy.rs`).

use factorium_domain::heavy::queue;
use factorium_domain::heavy::{Ask, Asker, Entry, HOST, LineJob, Queue, Reading};
use factum::Uuid;

use crate::fixture::room;

fn at(now: i64) -> Reading {
    room(now, u64::MAX)
}

fn entry(n: u128, queued_at: i64) -> Entry {
    Entry { ask: Ask { id: Uuid::from_u128(n), what: n.to_string(), ..Ask::default() }, queued_at, ..Entry::default() }
}

/// `e` with `f` done to its ask.
fn with(mut e: Entry, f: impl FnOnce(&mut Ask)) -> Entry {
    f(&mut e.ask);
    e
}

#[test]
fn a_line_move_past_its_bound_goes_ahead_of_a_programs_entry_as_of_a_workers() {
    let line =
        with(entry(3, 2), |a| a.asker = Asker::Line { checkout: "web".into(), job: LineJob::Cut, bound_at: Some(5) });
    let worker = Asker::Worker { worker: Some(Uuid::from_u128(9)), gate: None };
    for asker in [with(entry(1, 1), |a| a.asker = Asker::Program), with(entry(1, 1), |a| a.asker = worker.clone())] {
        let q = Queue { entries: vec![asker, line.clone()], ..Queue::default() };
        assert_eq!(queue::next(&q.entries, 6, queue::Order::default()).map(|e| e.ask.id), Some(line.ask.id));
    }
    // A cut, say, neither a worker's nor a program's: it keeps its place.
    let q = Queue { entries: vec![entry(1, 1), line.clone()], ..Queue::default() };
    assert_eq!(queue::next(&q.entries, 6, queue::Order::default()).map(|e| e.ask.id), Some(Uuid::from_u128(1)));
}

fn on(e: Entry, resources: &[&str]) -> Entry {
    with(e, |a| a.resources = resources.iter().map(|r| r.to_string()).collect())
}

#[test]
fn one_waiting_for_a_full_resource_holds_up_none_but_those_asking_for_it() {
    let holder = Entry { started_at: Some(1), ..on(entry(1, 0), &["FMGG"]) };
    let (second, third) = (on(entry(2, 2), &["FMGG", HOST]), entry(3, 3));
    let q = Queue { entries: vec![holder.clone(), second.clone(), third.clone()], ..Queue::default() };
    let why = q.may_start(second.ask.id, &at(10), 10).unwrap_err();
    assert!(why.starts_with("waits for FMGG, held by `1`"), "{why}");
    assert_eq!(q.may_start(third.ask.id, &at(10), 10), Ok(()), "the third starts at once: no host entry runs");
    assert_eq!(q.oldest(10).map(|e| e.ask.id), Some(third.ask.id), "the host's queue leaves the second out");
    assert!(!q.overheld(holder.ask.id, 1_000_000, 30), "a named resource is never cut short");
}

#[test]
fn a_workers_command_inside_its_hold_takes_no_slot_of_its_own() {
    let w = Uuid::from_u128(9);
    let held = Asker::Hold { worker: w, hold_for: 60, window: None };
    let hold = Entry { started_at: Some(1), ..with(on(entry(1, 0), &["FMGG"]), |a| a.asker = held) };
    let mine = with(on(entry(2, 2), &["FMGG"]), |a| a.asker = Asker::Worker { worker: Some(w), gate: None });
    let theirs = on(entry(3, 1), &["FMGG"]);
    let q = Queue { entries: vec![hold, mine.clone(), theirs.clone()], ..Queue::default() };
    assert_eq!(q.may_start(mine.ask.id, &at(10), 10), Ok(()));
    assert!(q.may_start(theirs.ask.id, &at(10), 10).is_err());
}

/// An event log written before askers had kinds: each `HeavyQueued` kept who
/// asked as the fields of its time (`worker`, `program`, `lands`,
/// `bound_at`, `hold_for`, `window`), and a line move or a worker's gate only
/// by its label. Read by this binary, each entry has the asker it was, and the
/// queue stands in the order that log gave.
#[test]
fn an_event_log_with_the_old_asker_fields_reads_with_its_askers_in_the_same_order() {
    use factorium_domain::declared::Kind;
    use factorium_domain::heavy::{Heavy, HeavyEvent, Window};
    use factum::Aggregate;
    use serde_json::json;
    const MIN: i64 = 60_000;
    let (worker, lands) = (Uuid::from_u128(0xa1), Uuid::from_u128(0xa2));
    let window = json!({ "from": 1320, "to": 420, "offset": 540 });
    let old = [
        json!({ "what": "cargo test", "worker": worker }),
        json!({ "what": "slimfit check", "program": true }),
        json!({ "what": "fast gate of web", "lands": lands, "bound_at": 600 * MIN }),
        json!({ "what": "slow gate of web", "bound_at": 0 }),
        json!({ "what": "hold of phone", "worker": worker, "hold_for": MIN, "resources": ["phone"], "window": window }),
        json!({ "what": "fast gate of web#1", "worker": worker }),
        json!({ "what": "idle work of api" }),
        json!({ "what": "cut of api" }),
    ];
    let mut q = Queue::default();
    for (n, fields) in old.into_iter().enumerate() {
        let mut data = json!({ "id": Uuid::from_u128(n as u128 + 1), "pid": 1, "rules": "0.1.0", "program": false,
            "worker": null, "bound_at": null, "hold_for": null, "window": null, "resources": [],
            "at": (n as i64 + 1) * MIN, "place": null });
        data.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        let event: HeavyEvent = serde_json::from_value(json!({ "type": "HeavyQueued", "data": data })).unwrap();
        Heavy::evolve(&mut q, event);
    }
    let window = Some(Window { from: 1320, to: 420, offset: 540 });
    let web = || "web".to_string();
    let askers: Vec<Asker> = q.entries.iter().map(|e| e.ask.asker.clone()).collect();
    assert_eq!(
        askers,
        [
            Asker::Worker { worker: Some(worker), gate: None },
            Asker::Program,
            Asker::Landing { checkout: web(), worker: lands, bound_at: Some(600 * MIN) },
            Asker::Line { checkout: web(), job: LineJob::Gate(Kind::Slow), bound_at: Some(0) },
            Asker::Hold { worker, hold_for: MIN, window },
            Asker::Worker { worker: Some(worker), gate: Some(Kind::Fast) },
            Asker::Idle { checkout: "api".into() },
            Asker::Line { checkout: "api".into(), job: LineJob::Cut, bound_at: None },
        ]
    );
    // As that log's queue stood: the promotion past its bound, the landing's gate ahead of the young
    // hold, then the shortest hold, then the oldest first.
    let line =
        queue::line(&q.entries, 9 * MIN, queue::Order { starve: 240 * MIN, default: 30 * MIN, landing_first: 5 * MIN });
    assert_eq!(line.iter().map(|e| e.ask.id.as_u128()).collect::<Vec<_>>(), [4, 3, 5, 1, 2, 6, 7, 8]);
    // Written again, it keeps its asker alone.
    let written = serde_json::to_value(&q.entries[4].ask).unwrap();
    assert_eq!(written["asker"]["by"], "hold");
    assert!(written.get("hold_for").is_none() && written.get("worker").is_none(), "{written}");
}
