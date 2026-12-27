//! The daemon as the database knows it: the programs it could not find when
//! it started, the run of ticks that failed in a row, and its last tick that
//! took past half the hang bound. A daemon that
//! cannot do its work is a finding, not a line in its log.

use factum_core::Aggregate;
use serde::{Deserialize, Serialize};

use std::collections::BTreeMap;

use crate::settings::{Setting, Settings, Time};
use crate::watch::Found;
use crate::when::minutes;
use crate::{command, id};

pub fn daemon_id() -> factum_core::Uuid {
    id("daemon")
}

/// Ticks that failed in a row: how many, and the last error.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Failing {
    pub ticks: u64,
    pub error: String,
}

/// A new binary whose ticks all failed, and the kept one the daemon went
/// back to: their versions, and the last error.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RolledBack {
    pub from: String,
    pub to: String,
    pub error: String,
}

/// A binary Homebrew links that the daemon does not swap to, as its proof
/// failed (docs/adr/0030): its version, and why.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Refused {
    pub version: String,
    pub why: String,
    /// The version the daemon runs, which it linked back in this one's
    /// place; `None`: the link was not put back.
    #[serde(default)]
    pub back: Option<String>,
}

/// A swap the daemon holds back: Homebrew links a version proven on this host, and what runs
/// beside the ticks keeps the daemon on the version it runs. Its findings are that version's
/// meanwhile, and may be stale.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HeldSwap {
    /// The version the daemon runs.
    pub runs: String,
    /// The newest version Homebrew linked, proven.
    pub links: String,
    /// Since when a swap, to this version or to one linked before it, was due and held (ms).
    pub since: i64,
    /// Awake clock ms at `since`; `None` for holds recorded before awake tracking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_awake: Option<i64>,
    /// What holds it, as the last tick saw it.
    pub by: Vec<String>,
    /// The steps of a cut that declares no `wait` are among what holds it: they may wait on a
    /// remote runner, and the swap cannot come before they end, so the drain holds no landing
    /// back. A cut's finish is brief: a landing let in for it would hold the swap for longer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

impl HeldSwap {
    /// Awake ms held at `(now, awake)`.
    pub fn held_ms(&self, now: i64, awake: i64) -> i64 {
        crate::when::awake_since(self.since, self.since_awake, now, awake)
    }

    /// Held past `swap_hold_max` at `(now, awake)`: the daemon drains, starting no new work a restart
    /// waits for (a line move, a landing's stack among them) until what holds it ended.
    pub fn drains(&self, now: i64, awake: i64, s: &Settings) -> bool {
        self.held_ms(now, awake) >= s.ms(Time::SwapHoldMax)
    }

    /// Draining, with no such cut ([`HeldSwap::cut`]) among what holds it: the daemon stacks no landing, and starts no
    /// stacked one's gate, until it swapped.
    pub fn holds_landings(&self, now: i64, awake: i64, s: &Settings) -> bool {
        self.drains(now, awake, s) && !self.cut
    }

    /// Why what the drain starts no more of waits: the swap, how long it is held and by what.
    pub fn draining(&self, now: i64, awake: i64) -> String {
        format!(
            "the daemon drains for its swap to factorium {}, held {} min by {}",
            self.links,
            minutes(self.held_ms(now, awake)),
            self.by.join(", ")
        )
    }
}

/// The daemon's last try to install the newest version of its own formula
/// from the tap, on a host that does not cut it: when it ended, and why it
/// failed, if it did.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Upgrade {
    pub at: i64,
    pub failed: Option<String>,
}

/// One step of a tick: its name and how long it took, ms.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub step: String,
    pub ms: i64,
}

/// A tick's steps as each ends, on the app's clock, in order. A step is
/// named either as it ends ([`Steps::ended`]) or as it begins
/// ([`Steps::begin`]): one named as it begins is the one that failed when its
/// work returns an error, and its time is charged to it, not to the next step
/// to end: a 140 s settle that failed once read as a slow proof.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Steps {
    last: i64,
    running: Option<String>,
    pub all: Vec<Step>,
}

impl Steps {
    /// A tick that starts `now`.
    pub fn at(now: i64) -> Self {
        Steps { last: now, running: None, all: Vec::new() }
    }

    /// `step` begins `now`; the one begun before, if any, ends.
    pub fn begin(&mut self, step: &str, now: i64) {
        self.end(now);
        self.running = Some(step.into());
    }

    /// The step begun last, if it runs still, ends `now`.
    pub fn end(&mut self, now: i64) {
        if let Some(step) = self.running.take() {
            self.ended(&step, now);
        }
    }

    /// The step begun last, if it runs still, failed `now`: it ends as `<step> (failed)`.
    pub fn failed(&mut self, now: i64) {
        if let Some(step) = self.running.take() {
            self.ended(&format!("{step} (failed)"), now);
        }
    }

    /// `step` ended `now`.
    pub fn ended(&mut self, step: &str, now: i64) {
        self.all.push(Step { step: step.into(), ms: now - self.last });
        self.last = now;
    }

    /// The step it spent most in: the first of those that took as long.
    pub fn longest(&self) -> Step {
        // max_by_key keeps the last of equals: from the end, that is the first.
        self.all.iter().rev().max_by_key(|s| s.ms).cloned().unwrap_or_default()
    }
}

/// A checkout's jobs of one kind (`landing`, `promotion`, `cut`, `idle`) that a tick could not
/// carry on, and why: the tick went on with every other.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Failed {
    pub checkout: String,
    pub kind: String,
    pub error: String,
}

/// How many quick ticks in a row after a slow one resolve it: ticks are
/// slow no longer.
pub const QUICK_TICKS_RESOLVE: u32 = 5;

/// A tick that took past half the hang bound: when it ended, how long it
/// took, ms, the step it spent most in, why it failed, if it did, and the
/// quick ticks in a row since, counted up to [`QUICK_TICKS_RESOLVE`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SlowTick {
    pub at: i64,
    pub took_ms: i64,
    pub longest: Step,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub quick_since: u32,
}

impl SlowTick {
    /// Whether ticks are still slow: fewer than [`QUICK_TICKS_RESOLVE`] quick ones since.
    pub fn stands(&self) -> bool {
        self.quick_since < QUICK_TICKS_RESOLVE
    }
}

/// Minimum sleep duration (`monotonic - awake` delta) counted as OS sleep
/// rather than clock-read jitter, ms.
pub const SLEEP_STEP_MS: i64 = 10_000;

/// Continuous awake time without sleeping after which a host-sleep episode clears, ms.
pub const AWAKE_CLEAR_MS: i64 = 5 * 60 * 1000;

/// The host sleeping while the daemon runs: since when (wall ms), total time
/// slept in this episode (ms), when it last woke (wall and awake ms), and what
/// power source it was on (`"battery (95%)"`, `"AC"`, etc.).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HostSleep {
    pub since: i64,
    pub slept_ms: i64,
    pub last_at: i64,
    pub last_awake: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power: Option<String>,
}

impl HostSleep {
    /// Whether this sleep episode is still active at `(now, awake)`.
    pub fn active(&self, now: i64, awake: i64) -> bool {
        crate::when::awake_since(self.last_at, Some(self.last_awake), now, awake) < AWAKE_CLEAR_MS
    }

    /// Accumulates `slept_ms` into an active episode, or opens a new one from `since`.
    pub fn record(
        existing: Option<HostSleep>,
        since: i64,
        slept_ms: i64,
        now: i64,
        awake: i64,
        power: Option<String>,
    ) -> HostSleep {
        let active = existing.filter(|s| s.active(now, awake));
        HostSleep {
            since: active.as_ref().map_or(since, |s| s.since),
            slept_ms: active.as_ref().map_or(0, |s| s.slept_ms) + slept_ms,
            last_at: now,
            last_awake: awake,
            power: power.or_else(|| active.and_then(|s| s.power)),
        }
    }

    /// Doctor's one finding when the host sleeps while work is under way,
    /// replacing the stall/timeout findings that follow from it.
    pub fn finding(&self) -> Found {
        let span = if self.slept_ms >= 60_000 {
            format!("{} min", minutes(self.slept_ms))
        } else {
            format!("{} s", self.slept_ms / 1000)
        };
        let power = self.power.as_deref().unwrap_or("unknown power");
        Found::new(
            "host:sleep".into(),
            format!(
                "the host has been sleeping since {} ({span} asleep), on {power}, while work is under way",
                crate::when::utc(self.since)
            ),
            "keep the host awake while factorium has work under way (plug in power, keep the lid open, or prevent \
             sleep with `caffeinate -s` / `pmset`); this clears once the host stays awake",
        )
    }
}

/// Whether doctor finding `key` is a stall or wall-clock overdue finding that
/// follows from the host sleeping and is replaced by `host:sleep`.
pub fn caused_by_sleep(key: &str) -> bool {
    ["queue:", "landing:", "unpromoted:", "uncut:", "held:", "daemon:swap-held:", "notice:", "listen:"]
        .iter()
        .any(|p| key.starts_with(p))
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Daemon {
    /// When it last started.
    pub started_at: i64,
    /// The PATH it started with.
    pub path: String,
    /// The programs it needs and did not find on that PATH.
    pub missing: Vec<String>,
    pub failing: Option<Failing>,
    /// Its last rollback, until a binary Homebrew links ticks well.
    pub rolled_back: Option<RolledBack>,
    /// Its last tick past half the hang bound.
    pub slow: Option<SlowTick>,
    /// The linked binary it does not swap to, until a link names another.
    pub refused: Option<Refused>,
    /// The swap it holds back, until it swaps or the link names no other version.
    #[serde(default)]
    pub held: Option<HeldSwap>,
    /// Its last upgrade from the tap.
    pub upgrade: Option<Upgrade>,
    /// Each role directory whose last check before a start found it lacking
    /// what its workers need, by its path: its issues wait.
    #[serde(default)]
    pub roles: BTreeMap<String, Lacking>,
    /// What its last tick that did its work could not carry on, each checkout's own.
    #[serde(default)]
    pub failed: Vec<Failed>,
    /// Why its last `rolesmith sync --global`, after a cut's install or a library's promotion,
    /// failed; `None`: it worked, or none ran.
    #[serde(default)]
    pub global_sync: Option<String>,
    /// What this host lacks of what each checkout's gate needs, while a gate waits for it.
    #[serde(default)]
    pub gate_lacks: GateLacks,
    /// Active host-sleep episode seen by the daemon, until the host stays awake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sleep: Option<HostSleep>,
}

/// What this host lacks of each checkout's `[gate.needs]`, by its name.
pub type GateLacks = BTreeMap<String, Vec<GateLack>>;

/// One thing a role needs that this host lacks, as rolesmith names it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lack {
    /// `program` or `entry` (an optokens Secret, as rolesmith names it).
    pub kind: String,
    pub name: String,
    pub reason: String,
    /// The command that fixes it.
    pub fix: String,
}

/// What a role directory lacks, as its last check found: each thing rolesmith names, and why
/// the check or install failed, where one did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lacking {
    pub lacks: Vec<Lack>,
    /// What rolesmith said where it named nothing: its install failed, or it could not check.
    pub failed: Option<String>,
}

impl Lacking {
    /// Whether an install may give what it lacks: a program, never an entry, and not the same
    /// lack an install already left so.
    pub fn to_install(&self, before: Option<&Lacking>) -> bool {
        self.lacks.iter().any(|l| l.kind == "program") && before.is_none_or(|b| b.lacks != self.lacks)
    }

    /// What it lacks, each thing with why: one line for the watch.
    pub fn what(&self) -> String {
        let mut said: Vec<String> =
            self.lacks.iter().map(|l| format!("{} `{}` ({})", l.kind, l.name, l.reason)).collect();
        said.extend(self.failed.iter().map(|f| format!("rolesmith: {f}")));
        said.join("; ")
    }

    /// The fixes rolesmith gives, each once, in its order.
    fn fixes(&self) -> Vec<String> {
        let mut fixes = Vec::new();
        for l in &self.lacks {
            if !fixes.contains(&l.fix) {
                fixes.push(l.fix.clone());
            }
        }
        fixes
    }
}

/// How long one gate-need check runs before it counts as failed, s.
pub const CHECK_LIMIT_S: u64 = 60;
/// How long what gate-need checks found is trusted while a gate asks, and kept once none does, s.
pub const RECHECK_S: i64 = 60;
/// How many of the last lines a gate-need check printed a finding quotes.
pub const SAID_LINES: usize = 3;

/// One of a checkout's `[gate.needs]` that this host lacks (ADR 0075).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateLack {
    pub name: String,
    /// How its check failed and the last lines it said: how to fix it.
    pub said: String,
}

impl GateLack {
    fn found(&self, checkout: &str) -> Found {
        let GateLack { name, said } = self;
        Found::new(
            format!("need:{checkout}:{name}"),
            format!(
                "this host lacks `{name}`, which the gate of {checkout} needs ([gate.needs] in its factorium.toml), so \
                 its landings and promotion wait, none of them red for it: {said}"
            ),
            format!(
                "do what its check says: {said}. It is checked again while a gate waits for it, and the gate starts \
                 once it passes; where the check itself is wrong, fix it in the repo's factorium.toml"
            ),
        )
    }
}

/// The names of `lacks`, as one line.
pub fn lacks_named(lacks: &[GateLack]) -> String {
    lacks.iter().map(|l| l.name.as_str()).collect::<Vec<_>>().join(", ")
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum DaemonEvent {
    DaemonStarted {
        at: i64,
        path: String,
        missing: Vec<String>,
    },
    TickFailed {
        at: i64,
        error: String,
    },
    TickDone,
    RolledBack {
        at: i64,
        rolled_back: RolledBack,
    },
    RollbackOver,
    TickSlow(SlowTick),
    /// A tick under half the hang bound, after a slow one that still stands.
    TickQuick,
    SwapRefused(Option<Refused>),
    /// The swap held back, or none, as it changed.
    SwapHeld(Option<HeldSwap>),
    UpgradeTried(Upgrade),
    /// A role directory was checked.
    RoleChecked(RoleChecked),
    /// What a tick could not carry on is no longer what the one before it could not.
    CheckoutsFailed(Vec<Failed>),
    /// A `rolesmith sync --global` ended otherwise than the last: why it failed, or `None`.
    GlobalSynced(Option<String>),
    /// What the checkouts' gates wait for the host to have changed: all of it now.
    GateNeedsChecked(GateLacks),
    /// The host-sleep episode changed: started, accumulated more sleep, or cleared.
    HostSlept(Option<HostSleep>),
}

pub struct Daemons;

impl Aggregate for Daemons {
    const NAME: &'static str = "daemon";
    type State = Daemon;
    type Event = DaemonEvent;

    fn evolve(s: &mut Daemon, event: DaemonEvent) {
        match event {
            DaemonEvent::DaemonStarted { at, path, missing } => {
                (s.started_at, s.path, s.missing) = (at, path, missing);
            }
            DaemonEvent::TickFailed { error, .. } => {
                let f = s.failing.get_or_insert_with(Failing::default);
                f.ticks += 1;
                f.error = error;
            }
            DaemonEvent::TickDone => s.failing = None,
            DaemonEvent::RolledBack { rolled_back, .. } => s.rolled_back = Some(rolled_back),
            DaemonEvent::RollbackOver => s.rolled_back = None,
            DaemonEvent::TickSlow(slow) => s.slow = Some(slow),
            DaemonEvent::TickQuick => s.slow.iter_mut().for_each(|t| t.quick_since += 1),
            DaemonEvent::SwapRefused(r) => s.refused = r,
            DaemonEvent::SwapHeld(h) => s.held = h,
            DaemonEvent::UpgradeTried(u) => s.upgrade = Some(u),
            DaemonEvent::RoleChecked(RoleChecked { dir, lacking: Some(l) }) => _ = s.roles.insert(dir, l),
            DaemonEvent::RoleChecked(RoleChecked { dir, lacking: None }) => _ = s.roles.remove(&dir),
            DaemonEvent::CheckoutsFailed(failed) => s.failed = failed,
            DaemonEvent::GlobalSynced(why) => s.global_sync = why,
            DaemonEvent::GateNeedsChecked(lacks) => s.gate_lacks = lacks,
            DaemonEvent::HostSlept(sleep) => s.sleep = sleep,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Start {
    pub path: String,
    pub missing: Vec<String>,
}

command!(StartDaemon, "daemon.start", Daemons, Start, |_p| daemon_id(), |s, p, now| {
    Ok(vec![DaemonEvent::DaemonStarted { at: now.0, path: p.path.clone(), missing: p.missing.clone() }])
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ticked {
    /// Why the tick failed; `None`: it did its work.
    pub error: Option<String>,
    /// How long it took, ms, and its longest step, when that was past half the hang bound.
    pub slow: Option<(i64, Step)>,
    /// What it could not carry on of one checkout or another; `None`: not known, as it failed itself.
    #[serde(default)]
    pub failed: Option<Vec<Failed>>,
    /// Whether it left a worker's start under way beside the ticks, how that goes not known yet.
    #[serde(default)]
    pub starting: bool,
    /// Updated host-sleep episode when it changed (`Some(Some(_))` started/updated,
    /// `Some(None)` cleared, `None` unchanged).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sleep: Option<Option<HostSleep>>,
}

// A tick's outcome: a failure adds to the run; a success ends it, unless a start is still under
// way: a start that always fails does so in the tick after the one that began it. A slow one is kept;
// a quick one counts toward resolving the last slow one, until it does. What it could not carry on
// is kept when it changed.
command!(NoteTick, "daemon.tick", Daemons, Ticked, |_p| daemon_id(), |s, p, now| {
    let mut events = match (&p.error, &s.failing) {
        (Some(e), _) => vec![DaemonEvent::TickFailed { at: now.0, error: e.clone() }],
        (None, Some(_)) if !p.starting => vec![DaemonEvent::TickDone],
        (None, _) => Vec::new(),
    };
    match &p.slow {
        Some((took_ms, longest)) => events.push(DaemonEvent::TickSlow(SlowTick {
            at: now.0,
            took_ms: *took_ms,
            longest: longest.clone(),
            error: p.error.clone(),
            quick_since: 0,
        })),
        None if s.slow.as_ref().is_some_and(SlowTick::stands) => events.push(DaemonEvent::TickQuick),
        None => {}
    }
    if let Some(failed) = p.failed.as_ref().filter(|f| **f != s.failed) {
        events.push(DaemonEvent::CheckoutsFailed(failed.clone()));
    }
    if let Some(sleep) = p.sleep.as_ref().filter(|sl| **sl != s.sleep) {
        events.push(DaemonEvent::HostSlept(sleep.clone()));
    }
    Ok(events)
});

// The rollback the kept binary ticked well after; `None`: a binary Homebrew links ticked well,
// and the last rollback is over.
command!(NoteRollback, "daemon.rollback", Daemons, Option<RolledBack>, |_p| daemon_id(), |s, p, now| {
    Ok(match (p, &s.rolled_back) {
        (Some(r), _) => vec![DaemonEvent::RolledBack { at: now.0, rolled_back: r.clone() }],
        (None, Some(_)) => vec![DaemonEvent::RollbackOver],
        (None, None) => Vec::new(),
    })
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Swap {
    /// The linked binary whose proof failed; `None`: the link names this
    /// binary's version, or one that proved.
    pub refused: Option<Refused>,
    /// The version the link names.
    #[serde(default)]
    pub links: String,
}

// A refusal the daemon linked back from stands while the link names the version it put back.
command!(NoteSwap, "daemon.swap", Daemons, Swap, |_p| daemon_id(), |s, p, now| {
    let back = s.refused.as_ref().and_then(|r| r.back.as_ref());
    let put_back = p.refused.is_none() && back.is_some_and(|b| *b == p.links);
    crate::only(p.refused != s.refused && !put_back, DaemonEvent::SwapRefused(p.refused.clone()))
});

// The swap held back, or `None`: none is due, or none holds it. Kept only when it changed,
// what holds it among it.
command!(NoteSwapHeld, "daemon.swap_held", Daemons, Option<HeldSwap>, |_p| daemon_id(), |s, p, _now| {
    crate::only(*p != s.held, DaemonEvent::SwapHeld(p.clone()))
});

// Why the upgrade from the tap failed; `None`: brew upgraded, or had nothing newer.
command!(NoteUpgrade, "daemon.upgrade", Daemons, Option<String>, |_p| daemon_id(), |s, p, now| {
    Ok(vec![DaemonEvent::UpgradeTried(Upgrade { at: now.0, failed: p.clone() })])
});

// How a `rolesmith sync --global` ended: why it failed, or `None`; kept only when it changed.
command!(NoteGlobalSync, "daemon.global_sync", Daemons, Option<String>, |_p| daemon_id(), |s, p, _now| {
    crate::only(*p != s.global_sync, DaemonEvent::GlobalSynced(p.clone()))
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoleChecked {
    pub dir: String,
    /// What it lacks; `None`: nothing.
    pub lacking: Option<Lacking>,
}

// A role directory's check before a start: kept only when it changes what is known of it.
command!(NoteRole, "daemon.role", Daemons, RoleChecked, |_p| daemon_id(), |s, p, _now| {
    let changed = s.roles.get(&p.dir) != p.lacking.as_ref();
    crate::only(changed, DaemonEvent::RoleChecked(p.clone()))
});

// What the checks of the gates' needs found, of every checkout: kept only when it changed.
command!(NoteGateLacks, "daemon.gate_lacks", Daemons, GateLacks, |_p| daemon_id(), |s, p, _now| {
    crate::only(*p != s.gate_lacks, DaemonEvent::GateNeedsChecked(p.clone()))
});

/// What the daemon's own files say of it, as the process edge reads them:
/// the live pid its pid file names, whether its lock is held, and when it
/// last ticked (wall-clock ms and awake ms on its clock).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Probe {
    pub pid: Option<u32>,
    pub locked: bool,
    pub ticked: Option<i64>,
    pub ticked_awake: Option<i64>,
}

/// Formats the daemon tick file: `<wall_ms> <awake_ms> <monotonic_ms>`.
pub fn format_ticked(now: i64, awake: i64, mono: i64) -> String {
    format!("{now} {awake} {mono}")
}

/// Parses the daemon tick file: `(wall_ms, awake_ms, monotonic_ms)`.
/// Single-integer files written by older daemons return `(Some(wall), None, None)`.
pub fn parse_ticked(text: &str) -> (Option<i64>, Option<i64>, Option<i64>) {
    let mut parts = text.split_whitespace().map(|s| s.parse().ok());
    (parts.next().flatten(), parts.next().flatten(), parts.next().flatten())
}

/// How long a daemon may go without a tick before it is taken to hang, ms:
/// five of its ticks, never under two minutes, as one tick fetches every checkout.
pub fn hang_bound(tick_every: i64) -> i64 {
    (5 * tick_every).max(120_000)
}

/// Whether a tick that took `took_ms` is slow: past half the hang bound, so
/// one twice as slow would read as a hung daemon.
pub fn slow(took_ms: i64, tick_every: i64) -> bool {
    took_ms > hang_bound(tick_every) / 2
}

/// Why no daemon runs, if none does: the pid file names no live process
/// that holds its lock, or the one that does has not ticked within the hang
/// bound of awake time (hung). One that has written no tick at all is a binary
/// older than the tick file (rolled back to, or not yet swapped): it runs.
pub fn down(p: &Probe, tick_every: i64, now: i64, awake: i64) -> Option<String> {
    let Some(pid) = p.pid else { return Some("its pid file names no live process".into()) };
    if !p.locked {
        return Some(format!("pid {pid}, which its pid file names, does not hold its lock"));
    }
    let silent = crate::when::awake_since(p.ticked?, p.ticked_awake, now, awake);
    (silent > hang_bound(tick_every))
        .then(|| format!("pid {pid} holds its lock and has not ticked for {} s: it hangs", silent / 1000))
}

/// How many zombie children the daemon may have before doctor names them: a
/// child it waits on is one for a moment at most.
pub const ZOMBIES_MAX: usize = 3;

/// The daemon as doctor reads it: what it keeps, and its children that
/// ended and that it has not reaped.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Seen {
    pub kept: Daemon,
    pub zombies: usize,
}

impl Seen {
    /// Doctor's findings of the daemon: what it could not find at start, a role
    /// it lacks, a gate's need this host lacks, its failing or slow ticks, each checkout it cannot carry on, a
    /// rollback, a swap refused, its zombies, an upgrade failed, a global sync failed.
    pub fn findings(&self, s: &Settings, now: i64, awake: i64, f: &mut Vec<Found>) {
        let d = &self.kept;
        for program in &d.missing {
            f.push(Found::new(
                format!("missing:{program}"),
                format!("the daemon cannot find `{program}` on its PATH: {}", d.path),
                "install it, or put its directory on the service's PATH (run `factorium service install` from a shell \
                 that finds it); the daemon checks again when it starts",
            ));
        }
        for (dir, lacking) in &d.roles {
            let fixes: Vec<String> = lacking.fixes().iter().map(|f| format!("`{f}`")).collect();
            let fixes = (!fixes.is_empty()).then(|| format!("run what rolesmith gives: {}; ", fixes.join(", ")));
            let fixes = fixes.unwrap_or_default();
            f.push(Found::new(
                format!("role:{dir}"),
                format!("role {dir} lacks what its workers need, so no worker starts with it: {}", lacking.what()),
                format!(
                    "{fixes}`rolesmith doctor --project {dir}` passes once all is there; the daemon checks again before \
                     each start with it, and starts its issues then"
                ),
            ));
        }
        f.extend(d.gate_lacks.iter().flat_map(|(checkout, lacks)| lacks.iter().map(|l| l.found(checkout))));
        if let Some(failing) = &d.failing
            && failing.ticks >= s.get(Setting::TickFailuresMax)
        {
            f.push(Found::new(
                "daemon:ticks".into(),
                format!("the daemon's last {} ticks failed: {}", failing.ticks, failing.error),
                "find what the error names (a program, a repo, the database) and fix it; daemon.log has every tick",
            ));
        }
        let mut checkouts: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for Failed { checkout, kind, error } in &d.failed {
            checkouts.entry(checkout).or_default().push(format!("{kind}: {error}"));
        }
        for (checkout, errors) in checkouts {
            f.push(Found::new(
                format!("failing:{checkout}"),
                format!("{checkout}: the daemon cannot carry on its {}", errors.join("; its ")),
                "fix what the error names (a path, the repo, its origin, the backend); each tick tries again, and every other \
                 checkout goes on meanwhile",
            ));
        }
        if let Some(slow) = d.slow.as_ref().filter(|s| s.stands()) {
            f.push(Found::new(
                format!("daemon:slow-tick:{}", slow.longest.step),
                format!(
                    "a daemon tick took {} s, past half the hang bound, {} min ago; it spent {} s in {}{}",
                    slow.took_ms / 1000,
                    minutes(now - slow.at),
                    slow.longest.ms / 1000,
                    slow.longest.step,
                    slow.error.as_ref().map(|e| format!("; the tick failed: {e}")).unwrap_or_default()
                ),
                "find what that step waits for (a child process, the network, a lock: `sample <pid> 3 -file \
                 \"$TMPDIR/factorium.sample.txt\"` while it runs, which writes nothing to /tmp) and move it \
                 beside the ticks, as the lines' gates are; twice as slow reads as a hung daemon",
            ));
        }
        if let Some(r) = &d.rolled_back {
            f.push(Found::new(
                "daemon:rollback".into(),
                format!("the daemon went back from factorium {} to {}: its ticks failed: {}", r.from, r.to, r.error),
                format!(
                    "{} cannot run here: fix what the error names and cut a newer version; the daemon swaps to that \
                     once Homebrew links it, never to {} again",
                    r.from, r.from
                ),
            ));
        }
        if let Some(r) = &d.refused {
            let (verb, runs) = match &r.back {
                Some(back) => (
                    "linked",
                    format!(
                        "Homebrew's link is put back to factorium {back}, which the daemon runs, and the keg of {} kept",
                        r.version
                    ),
                ),
                None => ("links", "the old binary runs on".into()),
            };
            f.push(Found::new(
                format!("daemon:refused:{}", r.version),
                format!("the daemon does not swap to factorium {}, which Homebrew {verb}: {}", r.version, r.why),
                format!(
                    "{runs}; fix what the error names (the copy it names is kept for a look) and cut a \
                     newer version; the daemon swaps to that once Homebrew links it and it proves, never to {}",
                    r.version
                ),
            ));
        }
        if let Some(h) = &d.held {
            let (bound, held) = (s.ms(Time::SwapHoldMax), h.held_ms(now, awake));
            // A watch round only once draining did not end it: a busy host holds every swap a while.
            f.push(Found {
                quiet: held < 2 * bound,
                ..Found::new(
                    format!("daemon:swap-held:{}", h.links),
                    format!(
                        "the daemon runs factorium {} while Homebrew links {}, proven here: its swap to a newer version, \
                         held {} min, waits for {}; its findings are {}'s meanwhile, and may be stale",
                        h.runs,
                        h.links,
                        minutes(held),
                        h.by.join(", "),
                        h.runs
                    ),
                    format!(
                        "held past `swap_hold_max` ({} s), the daemon starts no new line move, upgrade, notice or chat \
                         listing, nor stacks a landing or starts a waiting landing gate (it keeps its place, and \
                         starts after the swap), until what holds it ended, and swaps; none running is ended. Only \
                         while the steps of a cut that declares no `wait` hold it do landings go on. A cut holds it \
                         in its steps and its install, never in its `wait` for a release, which runs on through the \
                         swap. Held past twice that, find \
                         why what it names does not end (its gate's log, doctor's heavy queue)",
                        bound / 1000
                    ),
                )
            });
        }
        if self.zombies > ZOMBIES_MAX {
            f.push(Found::new(
                "daemon:zombies".into(),
                format!(
                    "the daemon has {} zombie children: processes it started that ended and that it never reaped; each \
                     holds a pid until the daemon ends",
                    self.zombies
                ),
                "find which spawn leaves its child unwaited (`ps -axo pid,ppid,stat,etime,comm` lists them, with when \
                 each started) and wait on it; `factorium stop` and `factorium service install` clears them meanwhile",
            ));
        }
        if let Some(why) = d.upgrade.as_ref().and_then(|u| u.failed.as_ref()) {
            f.push(Found::new(
                "daemon:upgrade".into(),
                format!("the daemon could not upgrade its own formula from the tap: {why}"),
                "fix what brew says (the network, the tap, a lock); the daemon tries again each `upgrade_every`, and \
                 a try that works ends this",
            ));
        }
        if let Some(why) = &d.global_sync {
            f.push(Found::new(
                "rolesmith:global".into(),
                format!("this host's global agent file may lack a new tool or role: {why}"),
                "fix what rolesmith says (`rolesmith doctor --global`; rolesmith itself on the daemon's PATH), then \
                 `rolesmith source update && rolesmith sync --global` mends the file now; the daemon retries it \
                 beside the ticks every 5 minutes (and after the next cut that installs a formula or promotion of a \
                 library), and one that works ends this",
            ));
        }
    }
}

/// No daemon runs, for `why` ([`crate::daemon::down`]): nothing lands,
/// starts or is watched until one does, so it is doctor's first finding.
/// `service` is launchd's target when it has the service loaded; `log` the
/// daemon's log.
pub fn no_daemon(why: &str, service: Option<&str>, log: &str) -> Found {
    let fix = match service {
        Some(target) => format!(
            "launchd has the service loaded and no daemon runs: read `launchctl print {target}` (its last exit) and \
             {log}; a hung one: `sample <pid> 3 -file \"$TMPDIR/factorium.sample.txt\"`, then `factorium stop` and \
             `factorium service install`"
        ),
        None => format!(
            "`factorium service install` from a shell whose PATH finds its programs; if launchd lists it \
             (`launchctl list | grep factorium`: its pid and last exit), {log} says how the last daemon ended"
        ),
    };
    Found::new("daemon:none".into(), format!("no daemon runs: {why}"), fix)
}
