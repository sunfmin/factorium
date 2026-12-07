//! The heavy queue's lines share one order (`Queue::whole`): any two
//! waiting entries stand in the same order on every resource's line they
//! share, so one that waits for several resources never waits on itself.
//! Each resource's own rule (room, slots) still says whether its head starts.

use factorium_domain::heavy::queue::Order;
use factorium_domain::heavy::{Ask, Entry, HOST, Queue, Reading};
use factum::Uuid;

const MIN: i64 = 60_000;
const ORDER: Order = Order { starve: 240 * MIN, default: 30 * MIN, landing_first: 5 * MIN };

fn entry(n: u128, what: &str, queued_at: i64, resources: &[&str], f: impl FnOnce(&mut Ask)) -> Entry {
    let resources = resources.iter().map(|r| r.to_string()).collect();
    let mut ask = Ask { id: Uuid::from_u128(n), what: what.into(), resources, ..Ask::default() };
    f(&mut ask);
    Entry { ask, queued_at, ..Entry::default() }
}

fn starts(q: &Queue, id: Uuid, now: i64, order: Order) -> Result<(), String> {
    q.may_start(id, Ok(u64::MAX), Ok(()), Reading { since: now, order, ..Reading::default() }, now)
}

#[test]
fn a_landings_gate_and_an_older_promotion_gate_on_two_shared_resources_do_not_wait_on_each_other() {
    // Watch round 574: workers' commands give way on the host only; the
    // promotion's gate asks for the host and a 2-slot simulator; the
    // landing's gate, queued after it, for both and a 1-slot database.
    let worker =
        |n: u128, at: i64| entry(n, &format!("check {n}"), at, &[HOST], |a| a.worker = Some(Uuid::from_u128(100 + n)));
    let promotion = entry(3, "slow gate of agent-xcode", 10 * MIN, &[HOST, "ios-simulator"], |_| {});
    let landing = entry(4, "fast gate of imealagent", 14 * MIN, &[HOST, "ios-simulator", "postgres"], |a| {
        a.lands = Some(Uuid::from_u128(104))
    });
    let entries = vec![worker(1, 0), worker(2, MIN), promotion.clone(), landing.clone()];
    let slots = [("ios-simulator".to_string(), 2), ("postgres".to_string(), 1)].into();
    let q = Queue { entries, slots, ..Queue::default() };
    let now = 15 * MIN;
    // The workers' commands not yet past `landing_first_bound`, as that round had no such bound.
    let order = Order { landing_first: 60 * MIN, ..ORDER };
    // Every slot free: one of the two gates starts.
    let started: Vec<Uuid> =
        [promotion.ask.id, landing.ask.id].into_iter().filter(|id| starts(&q, *id, now, order).is_ok()).collect();
    assert_eq!(started, [landing.ask.id], "{:?}", starts(&q, promotion.ask.id, now, order));
    // doctor shows the landing's gate first on both lines.
    for r in q.resources(now, order).iter().filter(|r| r.name != "postgres") {
        assert_eq!(r.waiting[0].entry, landing.ask.id, "{}", r.name);
        assert_eq!(r.waiting[0].why, None, "{}", r.name);
    }
}

/// A small deterministic generator: the same queues on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
}

const NAMES: [&str; 3] = [HOST, "sim", "db"];

/// A random waiting entry `n` on a random nonempty set of [`NAMES`].
fn random(rng: &mut Rng, n: u128) -> Entry {
    let mut on: Vec<&str> = NAMES.iter().copied().filter(|_| rng.one_in(2)).collect();
    if on.is_empty() {
        on.push(NAMES[rng.below(3) as usize]);
    }
    let queued_at = rng.below(300) as i64 * MIN;
    let (worker, program, lands) = match rng.below(4) {
        0 => (Some(Uuid::from_u128(1000 + n)), false, None),
        1 => (None, true, None),
        2 => (None, false, Some(Uuid::from_u128(2000 + n))),
        _ => (None, false, None),
    };
    let (urgent, bound_at) = (rng.one_in(5), rng.one_in(5).then_some(0));
    let hold_for = rng.one_in(2).then(|| rng.below(60) as i64 * MIN);
    entry(n, &n.to_string(), queued_at, &on, |a| {
        (a.worker, a.program, a.lands, a.urgent, a.bound_at, a.hold_for) =
            (worker, program, lands, urgent, bound_at, hold_for)
    })
}

#[test]
fn on_random_queues_every_two_entries_stand_in_one_order_on_every_line_they_share_and_one_starts() {
    let now = 300 * MIN;
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for round in 0..2000 {
        let entries: Vec<Entry> = (1..=2 + rng.below(10) as u128).map(|n| random(&mut rng, n)).collect();
        let slots = [("sim".to_string(), 1 + rng.below(2)), ("db".to_string(), 1)].into();
        let q = Queue { entries, slots, ..Queue::default() };
        let lines: Vec<Vec<Uuid>> =
            q.resources(now, ORDER).iter().map(|r| r.waiting.iter().map(|h| h.entry).collect()).collect();
        let place = |line: &[Uuid], id: Uuid| line.iter().position(|e| *e == id);
        for a in &lines {
            for b in &lines {
                for (i, x) in a.iter().enumerate() {
                    for y in &a[i + 1..] {
                        if let (Some(px), Some(py)) = (place(b, *x), place(b, *y)) {
                            assert!(px < py, "round {round}: {x} and {y} in two orders: {lines:?}\n{:?}", q.entries);
                        }
                    }
                }
            }
        }
        // Nothing runs and every slot is free: the queue never waits on itself.
        assert!(
            q.entries.iter().any(|e| starts(&q, e.ask.id, now, ORDER).is_ok()),
            "round {round}: none starts: {:?}",
            q.entries
        );
    }
}
