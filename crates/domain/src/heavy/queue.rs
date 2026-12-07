//! The heavy-command queue's start rule
//! (docs/adr/0011-resources-queue-shortest-hold-first.md; the urgent part,
//! ADR 0015): the shortest declared hold first, none starved past the
//! starve bound, starts beside what runs while there is room for their cost, the hold bound, and a line
//! move past its bound ahead of those that give way (one that yields, or a landing's
//! gate), then an urgent one, then a landing's gate, unless one that yields
//! waited past the landing-first bound (ADR 0060).
//!
//! The CPU reading is a share over a window: what started since the window
//! began is not all in it yet. So a start beside what runs needs room for its
//! own cost and for the cost of each started since then ([`Room`],
//! docs/adr/0059-the-heavy-queue-starts-by-learned-cost.md).

use uuid::Uuid;

/// Why the queue held a waiting entry, by kind: what
/// `issue show --steps` answers on its row as `held`, and `spent` as
/// `split.heavy_queued.by_reason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Held {
    /// Behind another in its line: the order (holds, resources, urgent, landings).
    Behind,
    /// A named resource's slots all held.
    Resource,
    /// A named resource down.
    Down,
    /// Outside its daily window.
    Window,
    /// Asked under rules the queue replaced.
    Stale,
    /// Its cost, with those started since the reading, past what `cpu_busy_max`
    /// leaves free. Kept as `settle` before costs were learned: the wait for
    /// a reading to show the last start.
    #[serde(alias = "settle")]
    Room,
    /// The CPU past `cpu_busy_max`. `load`, the load average past its bound,
    /// was kept until that bound went.
    #[serde(alias = "load")]
    Cpu,
    /// Memory under `memory_free_min`.
    Memory,
    /// Disk under `disk_floor_gib`.
    Disk,
}

impl Held {
    /// The kind of a reason the host's reading gave (`admission::room`,
    /// `admission::calm`): each starts with what it lacks, `cpu: …`.
    pub fn of_reading(why: &str) -> Held {
        match why.split(':').next() {
            Some("disk") => Held::Disk,
            Some("memory") => Held::Memory,
            _ => Held::Cpu,
        }
    }
}

/// Why an entry is held: its kind, and the reason as said.
pub type Holds = (Held, String);

/// One entry of the queue, as the rule reads it: the caller's entry says
/// what the rule needs through this.
pub trait Queued {
    fn id(&self) -> Uuid;
    /// What it is, to say what another waits behind.
    fn what(&self) -> &str;
    fn queued_at(&self) -> i64;
    fn started_at(&self) -> Option<i64>;
    /// Whether one past its bound goes ahead of it.
    fn yields(&self) -> bool;
    /// Whether it goes ahead of those that yield and are not, behind one past its bound.
    fn urgent(&self) -> bool;
    /// Whether it is a landing's gate: it goes ahead of those that yield
    /// and are not urgent, behind one past its bound and the urgent ones.
    fn lands(&self) -> bool;
    /// When what it does passes its bound, ms, if it has one.
    fn bound_at(&self) -> Option<i64>;
    /// The CPU it is read to take, in hundredths of a core.
    fn cost(&self) -> u64;
    /// How long it declared it holds what it waits for, ms; none: the default.
    fn declared(&self) -> Option<i64>;
    /// Since when it waits in the line at `now`, ms: when it was queued,
    /// unless it joined the line later.
    fn joined(&self, now: i64) -> i64;
}

/// How the line is ordered: how long one waits before it goes ahead of all
/// those that have not, how long one that declares no hold is read to
/// hold, and how long one that yields waits before landings' gates no
/// longer go ahead of it, ms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Order {
    pub starve: i64,
    pub default: i64,
    pub landing_first: i64,
}

impl Order {
    /// Whether `e` has waited in the line past the starve bound at `now`.
    pub fn starved<E: Queued>(self, e: &E, now: i64) -> bool {
        now - e.joined(now) > self.starve
    }

    /// Whether `e`, one that yields, has waited in the line past the
    /// landing-first bound at `now`: landings' gates queued after it no
    /// longer go ahead of it (ADR 0060).
    pub fn aged<E: Queued>(self, e: &E, now: i64) -> bool {
        e.yields() && !e.lands() && now - e.joined(now) > self.landing_first
    }

    /// How long `e` is read to hold, ms: what it declared, or the default.
    pub fn holds<E: Queued>(self, e: &E) -> i64 {
        e.declared().unwrap_or(self.default)
    }

    /// Where `e` stands in the line by its own: the starved first, oldest
    /// first; then the shortest hold, oldest first.
    fn key<E: Queued>(self, e: &E, now: i64) -> (bool, i64, i64, Uuid) {
        let starved = self.starved(e, now);
        (!starved, if starved { 0 } else { self.holds(e) }, e.queued_at(), e.id())
    }
}

/// Whether `e` gives way to those ranked ahead of it: one that yields,
/// or a landing's gate, which goes behind one past its bound and the urgent.
fn gives<E: Queued>(e: &E) -> bool {
    e.yields() || e.lands()
}

/// Whether `e` is past its bound at `now`.
fn overdue<E: Queued>(e: &E, now: i64) -> bool {
    e.bound_at().is_some_and(|b| now > b)
}

pub fn running<E: Queued>(entries: &[E]) -> impl Iterator<Item = &E> {
    entries.iter().filter(|e| e.started_at().is_some())
}

pub fn waiting<E: Queued>(entries: &[E]) -> impl Iterator<Item = &E> {
    entries.iter().filter(|e| e.started_at().is_none())
}

/// The waiting entry queued first.
pub fn oldest<E: Queued>(entries: &[E]) -> Option<&E> {
    waiting(entries).min_by_key(|e| (e.queued_at(), e.id()))
}

/// The waiting entries in the order they start at `now`, by `order`; but
/// one past its bound goes ahead of every entry that gives way, just
/// before the first of them; an urgent one ahead of every entry that gives
/// way and is not urgent, just before the first of them, behind those past
/// their bound; and a landing's gate behind the urgent ones, just before the
/// first of those that yield, are not urgent and not [`Order::aged`]: one
/// that waited past the landing-first bound keeps its own place, oldest first
/// with landings' gates. Given every resource's waiting entries at once, it is the one order of
/// which each resource's line is a part (`Queue::whole`).
pub fn line<E: Queued>(entries: &[E], now: i64, order: Order) -> Vec<&E> {
    let first = |of: fn(&E) -> bool| waiting(entries).filter(|e| of(e)).map(|e| order.key(e, now)).min();
    let (first_giving, first_ordinary) = (first(gives), first(|e| gives(e) && !e.urgent()));
    let young = |e: &E| e.yields() && !e.lands() && !e.urgent() && !order.aged(e, now);
    let first_young = waiting(entries).filter(|e| young(e)).map(|e| order.key(e, now)).min();
    let mut line: Vec<&E> = waiting(entries).collect();
    line.sort_by_cached_key(|e| {
        let own = order.key(*e, now);
        // Past its bound first, then urgent, then a landing's gate, then the rest, at a place they share.
        let (ahead_of, rank) = match (overdue(*e, now), e.urgent(), e.lands()) {
            (true, _, _) => (first_giving, 0),
            (false, true, _) => (first_ordinary, 1),
            (false, false, true) => (first_young, 2),
            (false, false, false) => (None, 3),
        };
        (ahead_of.map_or(own, |w| own.min(w)), rank, own)
    });
    line
}

/// The waiting entry that starts next at `now`: the first of its [`line`].
pub fn next<E: Queued>(entries: &[E], now: i64, order: Order) -> Option<&E> {
    line(entries, now, order).into_iter().next()
}

/// The CPU a reading found room for, in hundredths of a core: `free`, what
/// it left under the busy limit, and `pending`, the cost of those started
/// since its window began, which it does not show in full.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    pub free: u64,
    pub pending: u64,
}

impl Room {
    /// Whether there is room for one more of `cost`; else why not.
    pub fn fits(self, cost: u64) -> Result<(), Holds> {
        if self.pending.saturating_add(cost) <= self.free {
            return Ok(());
        }
        let cores = |c: u64| format!("{}.{:02}", c / 100, c % 100);
        let (cost, pending, free) = (cores(cost), cores(self.pending), cores(self.free));
        let since = "started since the reading";
        Err((Held::Room, format!("room: it takes {cost} cores and those {since} {pending}, of {free} free")))
    }
}

/// Whether `id` may start at `now`, `first` being the first of the line (of the
/// whole queue's one order, those waiting in `entries`), given the room the host has (or why
/// none) and whether it is calm (its memory used under its bound, or why
/// not); else why not. With nothing running, the first of the line starts on
/// a calm reading, room or not, or once the oldest waiting has waited `wait`
/// ms, however recent the first: memory used outside the queue holds the
/// line no longer than that.
pub fn may_start<E: Queued>(
    entries: &[E],
    first: Option<&E>,
    id: Uuid,
    room: Result<Room, String>,
    calm: Result<(), String>,
    wait: i64,
    now: i64,
) -> Result<(), Holds> {
    let first = match first {
        Some(e) if e.id() == id => e,
        Some(e) => return Err((Held::Behind, format!("waits behind {}", e.what()))),
        None => return Err((Held::Behind, "not waiting".into())),
    };
    let reading = |why: String| (Held::of_reading(&why), why);
    if running(entries).next().is_none() {
        let waited_out = oldest(entries).is_some_and(|o| now - o.queued_at() > wait);
        return calm.or_else(|why| if waited_out { Ok(()) } else { Err(why) }).map_err(reading);
    }
    room.map_err(reading)?.fits(first.cost())
}

/// Whether the running `id` holds others up past `bound` and must end.
pub fn overheld<E: Queued>(entries: &[E], id: Uuid, now: i64, bound: i64) -> bool {
    let Some(e) = entries.iter().find(|e| e.id() == id) else { return false };
    let waiting_since = waiting(entries).map(|w| w.queued_at()).min();
    match (e.started_at(), waiting_since) {
        (Some(started), Some(since)) => now - started.max(since) > bound,
        _ => false,
    }
}
