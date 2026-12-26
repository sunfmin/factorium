//! A resource's queue, by the domain's rule alone: the shortest declared
//! hold first, none starved past `starve_bound`, a hold with a window only
//! inside it, and the host's queue in its old order where none declares a
//! hold (factorium#286).

use factorium_domain::heavy::queue::{self, Held, Order};
use factorium_domain::heavy::{Ask, Asker, Entry, HOST, LineJob, Queue, Reading, Used, Window, cost, short};
use factorium_domain::settings::Settings;
use factorium_domain::start;
use factum::Uuid;

use crate::fixture::{by_worker, line_due, no_room, room};

const MIN: i64 = 60_000;
const ORDER: Order = Order { starve: 240 * MIN, default: 30 * MIN, landing_first: 5 * MIN };

fn entry(n: u128, queued_at: i64) -> Entry {
    Entry { ask: Ask { id: Uuid::from_u128(n), what: n.to_string(), ..Ask::default() }, queued_at, ..Entry::default() }
}

/// `e` with `f` done to its ask.
fn with(mut e: Entry, f: impl FnOnce(&mut Ask)) -> Entry {
    f(&mut e.ask);
    e
}

fn on(e: Entry, resources: &[&str]) -> Entry {
    with(e, |a| a.resources = resources.iter().map(|r| r.to_string()).collect())
}

/// A worker's hold of `name` for `min` minutes, asked at `queued_at`.
fn hold(n: u128, queued_at: i64, min: i64, name: &str) -> Entry {
    let worker = Uuid::from_u128(100 + n);
    with(on(entry(n, queued_at), &[name]), |a| a.asker = Asker::Hold { worker, hold_for: min * MIN, window: None })
}

/// `e`, a hold, with `f` done to it.
fn held(mut e: Entry, f: impl FnOnce(&mut i64, &mut Option<Window>)) -> Entry {
    let Asker::Hold { hold_for, window, .. } = &mut e.ask.asker else { panic!("a hold") };
    f(hold_for, window);
    e
}

fn starts(q: &Queue, id: Uuid, now: i64) -> Result<(), String> {
    q.may_start(id, &room(now, u64::MAX), now)
}

/// Why each waiting for resource `name` at `now` is not next, in the order they start.
fn whys(q: &Queue, name: &str, now: i64) -> Vec<Option<String>> {
    let r = q.resources(now, ORDER, &Default::default()).into_iter().find(|r| r.name == name).unwrap();
    r.waiting.into_iter().map(|h| h.why).collect()
}

#[test]
fn a_five_minute_hold_asked_after_a_160_minute_one_goes_first() {
    let (long, short) = (hold(1, 0, 160, "FMGG"), hold(2, MIN, 5, "FMGG"));
    let q = Queue { entries: vec![long.clone(), short.clone()], ..Queue::default() };
    assert_eq!(starts(&q, short.ask.id, 2 * MIN), Ok(()));
    assert_eq!(starts(&q, long.ask.id, 2 * MIN).unwrap_err(), "waits for FMGG behind `2`, a 5 min hold");
    // A command declares none: it is read as the default, between the two.
    let command = on(entry(3, 2 * MIN), &["FMGG"]);
    let q = Queue { entries: vec![long.clone(), command.clone()], ..Queue::default() };
    assert_eq!(starts(&q, command.ask.id, 3 * MIN), Ok(()));
    let shown = &q.resources(3 * MIN, ORDER, &Default::default())[0];
    assert_eq!(shown.waiting.iter().map(|h| h.entry).collect::<Vec<_>>(), [command.ask.id, long.ask.id]);
    assert_eq!(shown.waiting[1].why.as_deref(), Some("behind `3`, a 30 min hold (the default)"));
    assert_eq!((shown.waiting[1].declared, shown.waiting[0].why.clone()), (Some(160 * MIN), None));
    assert_eq!(whys(&q, HOST, 3 * MIN), Vec::<Option<String>>::new(), "none of them asks for the host");
    // Hours and minutes, as the owner reads them.
    let longer = hold(4, 0, 200, "FMGG");
    let q = Queue { entries: vec![long, longer.clone()], ..Queue::default() };
    assert_eq!(whys(&q, "FMGG", MIN), [None, Some("behind `1`, a 2 h 40 min hold".into())]);
    let (two_hours, half_a_minute) = (hold(5, 0, 120, "FMGG"), held(hold(6, 0, 0, "FMGG"), |h, _| *h = 30_000));
    let q = Queue { entries: vec![two_hours, longer.clone()], ..Queue::default() };
    assert_eq!(whys(&q, "FMGG", MIN), [None, Some("behind `5`, a 2 h hold".into())]);
    let q = Queue { entries: vec![half_a_minute, longer], ..Queue::default() };
    assert_eq!(whys(&q, "FMGG", MIN), [None, Some("behind `6`, a 30 s hold".into())]);
}

#[test]
fn a_long_hold_past_the_starve_bound_goes_ahead_of_short_ones() {
    let long = hold(1, 0, 160, "FMGG");
    let shorts = [hold(2, 200 * MIN, 5, "FMGG"), hold(3, 230 * MIN, 1, "FMGG")];
    let q = Queue { entries: [vec![long.clone()], shorts.to_vec()].concat(), ..Queue::default() };
    assert_eq!(starts(&q, shorts[1].ask.id, 240 * MIN), Ok(()), "at the bound, the shortest");
    let past = 240 * MIN + 1;
    assert_eq!(starts(&q, long.ask.id, past), Ok(()), "past it, the long one");
    assert_eq!(
        starts(&q, shorts[1].ask.id, past).unwrap_err(),
        "waits for FMGG behind `1`, waiting past the starve bound"
    );
}

#[test]
fn a_hold_with_a_window_starts_inside_it_only_and_joins_the_line_as_it_opens() {
    // 22:00-07:00 at UTC+9: 13:00 to 22:00 UTC.
    let window = Some(Window { from: 22 * 60, to: 7 * 60, offset: 9 * 60 });
    let night = held(hold(1, 0, 600, "FMGG"), |_, w| *w = window);
    let q = Queue { entries: vec![night.clone()], ..Queue::default() };
    let (noon_utc, opens, closes) = (12 * 60 * MIN, 13 * 60 * MIN, 22 * 60 * MIN);
    assert_eq!(starts(&q, night.ask.id, noon_utc).unwrap_err(), "waits for its window from 22:00");
    let shown = &q.resources(noon_utc, ORDER, &Default::default())[0];
    assert_eq!(shown.waiting[0].why.as_deref(), Some("waits for its window from 22:00"));
    assert_eq!(shown.waiting[0].window.as_deref(), Some("22:00-07:00"));
    assert_eq!(starts(&q, night.ask.id, opens), Ok(()), "inside, at its opening");
    assert_eq!(starts(&q, night.ask.id, closes - MIN), Ok(()), "inside, at 06:59");
    assert!(starts(&q, night.ask.id, closes).is_err(), "closed again at 07:00");
    // Waiting all day before its window: it joined the line as it opened, so it is not starved.
    let short = hold(2, opens + MIN, 5, "FMGG");
    let q = Queue { entries: vec![night.clone(), short.clone()], ..Queue::default() };
    assert_eq!(starts(&q, short.ask.id, opens + 2 * MIN), Ok(()));
    assert_eq!(starts(&q, night.ask.id, opens + 241 * MIN), Ok(()), "past the bound from its opening");
}

#[test]
fn the_hosts_queue_keeps_its_order_where_none_declares_a_hold() {
    // Ten hours apart, the first past the starve bound, a line move past its bound among them.
    let (a, b) = (with(entry(1, 0), |a| a.asker = by_worker(9)), entry(2, 600 * MIN));
    let line = with(entry(3, 601 * MIN), |a| a.asker = line_due(MIN));
    let q = Queue { entries: vec![b.clone(), line.clone(), a.clone()], ..Queue::default() };
    let order = |o| queue::line(&q.entries, 602 * MIN, o).iter().map(|e| e.ask.id).collect::<Vec<_>>();
    assert_eq!(order(ORDER), order(Order::default()));
    assert_eq!(order(ORDER), [line.ask.id, a.ask.id, b.ask.id]);
    assert_eq!(whys(&q, HOST, 602 * MIN)[1].as_deref(), Some("behind `3`, a line move past its bound"));
    // At its bound, not past it: a line move is first only as the oldest.
    let (due, then) = (with(entry(4, 0), |a| a.asker = line_due(MIN)), entry(5, MIN / 2));
    let q = Queue { entries: vec![due, then], ..Queue::default() };
    assert_eq!(whys(&q, HOST, MIN), [None, Some("behind `4`, queued before it".into())]);
}

#[test]
fn a_window_reads_two_times_of_day_that_differ() {
    use factorium_domain::when::window;
    assert_eq!(window("22:00-07:00"), Ok((1320, 420)));
    assert_eq!(window("9:30 - 10:05"), Ok((570, 605)));
    for bad in ["22:00", "22:00-22:00", "24:00-01:00", "10:60-11:00", "a-b"] {
        assert!(window(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_resource_of_two_slots_takes_two_holders_and_the_oldest_waiting_next() {
    let slots = std::collections::BTreeMap::from([("MAC".to_string(), 2)]);
    let one = Entry { started_at: Some(1), ..on(entry(1, 0), &["MAC"]) };
    let (two, three) = (on(entry(2, 1), &["MAC"]), on(entry(3, 2), &["MAC"]));
    let q = Queue { entries: vec![one.clone(), two.clone(), three.clone()], slots: slots.clone(), ..Queue::default() };
    assert_eq!(starts(&q, two.ask.id, 10), Ok(()));
    assert!(starts(&q, three.ask.id, 10).is_err(), "the oldest first");
    let two = Entry { started_at: Some(5), ..two };
    let q = Queue { entries: vec![one, two, three.clone()], slots, ..Queue::default() };
    assert!(starts(&q, three.ask.id, 10).unwrap_err().starts_with("waits for MAC, held by"));
}

/// Five of `cost` hundredths of a core each queued with nothing running, on
/// 18 cores read at 20%: how many start in one pass of the line, every one
/// asking on that one reading.
fn started_in_one_pass(cost: u64) -> usize {
    let r = start::Reading { cpu_busy: 20, cores: 18, memory_free: 60, disk_free: 1 << 40, ..Default::default() };
    let entries = (1..=5).map(|n| with(entry(n, n as i64), |a| a.cost = Some(cost))).collect();
    let (mut q, now) = (Queue { entries, ..Queue::default() }, MIN);
    let at = Reading { host: r, at: now, awake: None, settings: Settings::default() };
    for i in 0..5 {
        let may = q.may_start(q.entries[i].ask.id, &at, now);
        q.entries[i].started_at = may.is_ok().then_some(now);
    }
    q.running().count()
}

/// Until costs were learned, one started per reading: 2.67 ran at once on
/// 18 cores 40-50% busy, with 11.3 waiting.
#[test]
fn one_pass_starts_as_many_as_their_costs_leave_the_cpu_at_or_under_its_bound() {
    assert_eq!(started_in_one_pass(200), 5, "20% and 10 cores of 18: 76%");
    assert_eq!(started_in_one_pass(800), 1, "20% and 16 cores of 18 would be 109%");
    // The bound itself is room: 20% and 12.6 cores of 18 are 90%.
    assert_eq!((started_in_one_pass(630), started_in_one_pass(631)), (2, 1));
}

/// A start counts its cost until a reading whose whole window is after it
/// shows it; a hold, which runs nothing, never does; and one whose cost no
/// run taught is read as 4 cores.
#[test]
fn a_command_started_since_the_reading_counts_its_cost_until_one_taken_after_its_start() {
    let running = |e: Entry| Entry { started_at: Some(MIN), ..e };
    let next = with(entry(2, 0), |a| a.cost = Some(300));
    let held = |first: &Entry, free: u64, since: i64| {
        let q = Queue {
            entries: vec![running(first.clone()), running(hold(3, 0, 5, "MAC")), next.clone()],
            ..Queue::default()
        };
        q.held_back(next.ask.id, &room(since, free), 2 * MIN)
    };
    let first = with(entry(1, 0), |a| a.cost = Some(250));
    let why = "room: it takes 3.00 cores and those started since the reading 2.50, of 5.49 free";
    assert_eq!(held(&first, 549, MIN), Err((Held::Room, why.to_string())), "its window began as it started");
    assert_eq!(held(&first, 550, MIN), Ok(()));
    assert_eq!(held(&first, 300, MIN + 1), Ok(()), "a window begun after its start shows it");
    assert!(held(&first, 299, MIN + 1).is_err(), "its own cost counts on any reading");
    assert_eq!(
        (held(&entry(1, 0), 699, MIN).is_ok(), held(&entry(1, 0), 700, MIN)),
        (false, Ok(())),
        "4 cores unknown"
    );
    // One that asks for a device alone takes the CPU too.
    let (host, device) = (Entry { started_at: Some(0), ..entry(1, 0) }, running(on(first, &["FMGG"])));
    let q = Queue { entries: vec![host, device, next.clone()], ..Queue::default() };
    assert_eq!(q.may_start(next.ask.id, &room(MIN, 549), 2 * MIN).unwrap_err(), why);
}

/// The cost is the last runs' CPU time over their time: one that ended at
/// once weighs little.
#[test]
fn a_cost_is_the_cpu_time_of_the_last_runs_over_their_time() {
    let run = |cpu_ms, took_ms| Used { cpu_ms, took_ms };
    assert_eq!(cost(&[run(80_000, 10_000), run(20, 100)]), Some(792));
    assert_eq!((cost(&[]), cost(&[run(0, 0)])), (None, None));
}

/// A command is short when its last 5 runs took under 30 s at their 90th
/// percentile, of 5 the longest; with fewer, nothing says it is.
#[test]
fn a_command_is_short_by_the_90th_percentile_of_its_last_5_runs() {
    let runs = |took: &[u64]| took.iter().map(|&took_ms| Used { cpu_ms: 0, took_ms }).collect::<Vec<_>>();
    assert!(short(&runs(&[11_000, 5_000, 29_999, 2_000, 9_000])));
    assert!(!short(&runs(&[11_000, 5_000, 30_000, 2_000, 9_000])), "one of 5 at 30 s is its 90th percentile");
    assert!(!short(&runs(&[11_000, 5_000, 2_000, 9_000])), "4 runs say nothing");
    assert!(!short(&[]));
    // Waiting, it passes the line while memory and disk hold nothing, whatever runs.
    let running = Entry { started_at: Some(0), ..entry(1, 0) };
    let mine = with(entry(2, MIN), |a| a.short = true);
    let q = Queue { entries: vec![running.clone(), entry(3, 0), mine.clone()], ..Queue::default() };
    let (unheld, mut short_of_disk) = (room(MIN, 0), room(MIN, 0));
    short_of_disk.host.disk_free = 0;
    assert!(q.passes(mine.ask.id, &unheld, 2 * MIN));
    assert!(!q.passes(mine.ask.id, &short_of_disk, 2 * MIN), "memory or disk holds it");
    let device = on(mine.clone(), &["FMGG"]);
    let q = Queue { entries: vec![running, device.clone()], ..Queue::default() };
    assert!(!q.passes(device.ask.id, &unheld, 2 * MIN), "a named resource is waited for");
}

/// Seen 2026-12-04 20:31-20:32: with nothing running and the host past its
/// bound, `cargo clippy` had waited 397s, past `queue_wait_bound`
/// (300s), while the head of the line was a cut past its bound queued
/// 115s before: the queue started nothing. With nothing running, the
/// head starts once the oldest waiting has waited `queue_wait_bound`, the
/// head's own wait aside: memory the queue cannot free holds the line no
/// longer than that.
#[test]
fn past_the_memory_bound_with_nothing_running_the_head_starts_once_the_oldest_waited_out_the_bound() {
    let s = 1_000;
    let oldest = with(entry(1, 0), |a| a.asker = Asker::Worker { worker: Some(Uuid::from_u128(9)), gate: false });
    let line = Asker::Line { checkout: "web".into(), job: LineJob::Cut, bound_at: Some(MIN) };
    let cut = with(entry(2, 282 * s), |a| a.asker = line);
    let q = Queue { entries: vec![oldest.clone(), cut.clone()], ..Queue::default() };
    let memory = Err("memory: 70000 MiB used, over 61440 MiB".to_string());
    // `queue_wait_bound` as it is by default: 300 s.
    let starts = |id, now| {
        let mut at = room(now, 0);
        at.host.memory_used_mib = 70_000;
        at.settings.set.insert("memory_used_max_mib".into(), 61_440);
        q.may_start(id, &at, now)
    };
    assert_eq!(starts(cut.ask.id, 300 * s), memory, "the oldest has waited the bound, not past it");
    assert_eq!(starts(cut.ask.id, 397 * s), Ok(()), "the oldest waited past the bound: the head starts");
    assert_eq!(starts(oldest.ask.id, 397 * s).unwrap_err(), "waits for host behind `2`, a line move past its bound");
}

#[test]
fn each_asker_is_shown_as_who_keeps_asking_until_it_starts() {
    let (w, checkout) = (Uuid::from_u128(7), "web".to_string());
    let shown = [
        Asker::Line { checkout: checkout.clone(), job: LineJob::Cut, bound_at: None },
        Asker::Landing { checkout: checkout.clone(), worker: w, bound_at: None },
        Asker::Idle { checkout },
        Asker::Worker { worker: Some(w), gate: true },
        Asker::Hold { worker: w, hold_for: MIN, window: None },
        Asker::Program,
    ]
    .map(|a| a.shown());
    let worker = format!("worker {w}");
    assert_eq!(
        shown,
        [
            "the daemon's tick, for the cut of web",
            "the daemon's tick, for the fast gate of web",
            "the daemon's tick, for web's idle work",
            &worker,
            &worker,
            "a program or a `worker exclusive` run outside a worker",
        ]
    );
}

/// A waiting entry is asked each tick, and held each time: the queue keeps a hold again only as its
/// kind changes, or whom it waits behind; a reading's numbers, new at every ask, are no new hold.
#[test]
fn a_waiting_entry_keeps_a_hold_again_only_as_its_kind_or_whom_it_waits_behind_changes() {
    use factorium_domain::heavy::{Begin, HeavyEvent, HeldFrom, StartHeavy};
    use factum::{By, Command, Instant};
    let by = By::Principal("test".into());
    // The holds `id`'s ask keeps in `q` at `at`: its kind and why.
    let kept = |q: &Queue, id: Uuid, at: Reading| -> Vec<(Held, String)> {
        let now = Instant(at.at);
        let events = StartHeavy::decide(q, &Begin { id, at, rules: String::new() }, &by, now).unwrap().events;
        events
            .into_iter()
            .map(|e| match e {
                HeavyEvent::HeavyHeld { kind, why, .. } => (kind, why),
                _ => panic!("held, not started"),
            })
            .collect()
    };
    let last = |e: Entry, (kind, why): (Held, String)| Entry { held: vec![HeldFrom { at: 0, kind, why }], ..e };

    // With no room, behind the first of the line: kept once, then again only behind another.
    let (first, second) = (entry(1, 0), entry(2, MIN));
    let q = Queue { entries: vec![first.clone(), second.clone()], ..Queue::default() };
    let behind = kept(&q, second.ask.id, no_room(2 * MIN));
    assert!(matches!(behind.as_slice(), [(Held::Behind, w)] if w.contains("`1`")), "{behind:?}");
    let q = Queue { entries: vec![first.clone(), last(second.clone(), behind[0].clone())], ..Queue::default() };
    assert_eq!(kept(&q, second.ask.id, no_room(3 * MIN)), [], "still behind `1`");
    let other = (Held::Behind, "waits for host behind `9`".to_string());
    let q = Queue { entries: vec![first.clone(), last(second.clone(), other)], ..Queue::default() };
    assert_eq!(kept(&q, second.ask.id, no_room(3 * MIN)), behind, "behind another than before");

    // For the CPU beside what runs: its busy share changes at every reading, and is no new hold.
    let runs = Entry { started_at: Some(0), ..entry(9, 0) };
    let q = Queue { entries: vec![runs.clone(), first.clone()], ..Queue::default() };
    let cpu = kept(&q, first.ask.id, no_room(MIN));
    assert!(matches!(cpu.as_slice(), [(Held::Cpu, _)]), "{cpu:?}");
    let mut busier = no_room(2 * MIN);
    busier.host.cpu_busy = 100;
    let q = Queue { entries: vec![runs, last(first.clone(), cpu[0].clone())], ..Queue::default() };
    let again = kept(&q, first.ask.id, busier);
    assert_eq!(again, [], "the CPU again, at another reading");
}
