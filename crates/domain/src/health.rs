//! A live worker's health. Each tick the daemon makes one observation of a
//! worker — what its session shows, what its processes hold — and one
//! command, [`Observe`], records it and answers the verdict: wait for the
//! watch and why, end it on a used-up account or a harness that fell, or
//! nothing. The rules (up, fell, hot, hung, silent, stuck, quota, limit) and their
//! fixed bounds are ADR 0023's,
//! off the path; their clocks live here. The hot rule:
//! whether one session's processes hold more of the host than their
//! share ([`Load::over`]), and whether they sit idle ([`quiet`]). The
//! stuck rule: an idle worker's background processes whose trees gained no CPU
//! time for `stall_bound` ([`Stills`]) are named in its episode, and open
//! one before its declared wait ends when nothing else of them moves,
//! unless all that holds them is a stdin reader to end ([`reads_stdin`]).

use std::collections::BTreeMap;

use factum_core::{Event, Uuid};
use serde::{Deserialize, Serialize};

use crate::settings::{Setting, Settings, Time};
use crate::when::minutes;
use crate::worker::{Behind, Limit, Status, Waiting, Worker, WorkerEvent, Workers};
use crate::{command, no};

/// What one session's processes held at one reading.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Load {
    /// Percent of the whole CPU (all cores).
    pub cpu: f64,
    pub rss_kib: u64,
    pub procs: u64,
}

/// Below this share of one core, a session's processes together use next
/// to no CPU: a command blocked, not working.
const QUIET_CPU: f64 = 2.0;

impl Load {
    /// What processes holding `core_percent` of one core, `rss_kib` and
    /// `procs` hold on a host of `cores`.
    pub fn of(core_percent: f64, rss_kib: u64, procs: u64, cores: usize) -> Load {
        Load { cpu: core_percent / cores as f64, rss_kib, procs }
    }

    /// Which of one worker's shares of the host the load is past, if any.
    pub fn over(&self, s: &Settings) -> Option<String> {
        let (cpu, memory_gib, procs_max) =
            (s.get(Setting::WorkerCpuShare), s.get(Setting::WorkerMemoryGib), s.get(Setting::WorkerProcsMax));
        if self.cpu > cpu as f64 {
            return Some(format!("cpu {:.0}% over its share of {cpu}%", self.cpu));
        }
        if self.rss_kib > memory_gib * (1 << 20) {
            return Some(format!("memory {} GiB over {memory_gib} GiB", self.rss_kib >> 20));
        }
        if self.procs > procs_max {
            return Some(format!("{} processes, over {procs_max}", self.procs));
        }
        None
    }
}

/// Whether processes using `core_percent` of one core between them sit idle.
pub fn quiet(core_percent: f64) -> bool {
    core_percent < QUIET_CPU
}

/// A process beneath a shell a worker's engine started (one of its
/// background commands, as its turn is closed), as one reading saw it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Background {
    pub pid: u32,
    #[serde(default)]
    pub ppid: u32,
    /// How long ago it started, in seconds.
    pub elapsed_s: u64,
    /// How long its tree has gained no CPU time, ms ([`Stills::still_ms`]).
    pub still_ms: i64,
    pub command: String,
    /// What its standard input is (`pipe`, `socket`, `file`), if read.
    pub stdin: Option<String>,
    /// Something may still write to its standard input, a pipe or a socket.
    #[serde(default)]
    pub stdin_open: bool,
}

/// The longest command line a stuck process is named by.
const COMMAND_SHOWN: usize = 200;

impl Background {
    /// Its command line, as much of it as names it.
    fn shown(&self) -> String {
        self.command.chars().take(COMMAND_SHOWN).collect()
    }

    /// The line an episode names it by: what the watch needs to `kill` it.
    fn line(&self) -> String {
        let stdin = self.stdin.as_deref().map_or(String::new(), |k| format!(", stdin a {k}"));
        format!("pid {} (up {} min{stdin}): {}", self.pid, self.elapsed_s / 60, self.shown())
    }
}

/// Each process's tree (itself and every process beneath it) as last
/// read, and since when it has held still (ms): the clock of how long a
/// process's tree gained no CPU time. A tree that works through
/// short-lived children moves though each long-lived process in it holds
/// its own CPU time: a child that started or ended changes its members.
/// A child that started and ended wholly between two readings is not
/// seen (`ps` sums no reaped child's CPU time into its parent's on
/// macOS). Kept by the daemon between ticks; one that restarts starts
/// each clock again.
#[derive(Clone, Debug, Default)]
pub struct Stills(BTreeMap<u32, (Tree, i64)>);

/// What a reading saw of one process's tree: the CPU time its members
/// used between them, and which they are (a sum of a mix of each pid, so
/// one that starts or ends changes it).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Tree {
    cpu: u64,
    members: u64,
}

/// A pid spread over all 64 bits (splitmix64's finalizer), so the sum of
/// a tree's members tells one set of pids from another.
fn mix(pid: u32) -> u64 {
    let mut z = u64::from(pid).wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

impl Stills {
    /// Takes in one reading at `now` of each process's pid, parent's pid
    /// and CPU time in hundredths of a second; a process not in it is
    /// forgotten.
    pub fn read(&mut self, procs: impl IntoIterator<Item = (u32, u32, u64)>, now: i64) {
        let procs: BTreeMap<u32, (u32, u64)> = procs.into_iter().map(|(pid, ppid, cpu)| (pid, (ppid, cpu))).collect();
        let mut trees: BTreeMap<u32, Tree> = BTreeMap::new();
        for (&pid, &(_, cpu)) in &procs {
            // It counts in its own tree and in each of its ancestors'.
            let mut up = Some(pid);
            let mut seen = Vec::new();
            while let Some(at) = up.filter(|at| !seen.contains(at)) {
                seen.push(at);
                let tree = trees.entry(at).or_default();
                tree.cpu += cpu;
                tree.members = tree.members.wrapping_add(mix(pid));
                up = procs.get(&at).map(|(ppid, _)| *ppid).filter(|ppid| procs.contains_key(ppid));
            }
        }
        let was = std::mem::take(&mut self.0);
        for (pid, tree) in trees {
            let since = was.get(&pid).filter(|(t, _)| *t == tree).map_or(now, |(_, t)| *t);
            self.0.insert(pid, (tree, since));
        }
    }

    /// How long, at `now`, the tree of process `pid`, started `elapsed_s`
    /// ago, has gained no CPU time and kept its members: never longer than
    /// it has lived, so a pid used again starts its own clock.
    pub fn still_ms(&self, pid: u32, elapsed_s: u64, now: i64) -> i64 {
        let since = self.0.get(&pid).map_or(now, |(_, t)| *t);
        (now - since).min(elapsed_s as i64 * 1000)
    }
}

/// How long a session's harness has to come up from its start: past it, a
/// worker's goes to the watch, or, one that ran before, is started again;
/// the watch's is started again.
pub const UP_BOUND_MS: i64 = 5 * 60 * 1000;

/// How long a used-up account is left alone: its screen gives no time.
const QUOTA_REST_MS: i64 = crate::when::HOUR;

/// What a session is doing, seen from outside.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Sight {
    /// Its terminal is gone.
    Gone,
    /// Its account is used up: the line that says so, and until when (ms),
    /// where its screen said.
    Quota(String, Option<i64>),
    /// Its engine is at its limit until then (ms): the words that say so,
    /// the window of its account it spent, as stablehand names it
    /// (`None`: the whole account), and whether it goes on by itself once
    /// the limit resets (`goes_on`), nothing typed at it.
    Limit {
        said: String,
        until: i64,
        window: Option<String>,
        #[serde(default)]
        goes_on: bool,
    },
    /// Its harness stopped: the line that says so.
    Stopped(String),
    /// Its harness is not up in its terminal (not yet, or no longer): why.
    Down(String),
    /// A turn is open: the hash of its screen.
    Open(u64),
    /// Its turn closed at this time, in ms; `None`: no session file says.
    Closed(Option<i64>),
}

/// One look at one live worker.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Observation {
    pub worker: Uuid,
    pub sight: Sight,
    pub load: Load,
    /// Its processes sit next to idle.
    pub quiet: bool,
    /// A heavy entry of its own waits in the queue, or runs alive within
    /// the hold bound.
    #[serde(default)]
    pub heavy: bool,
    /// Its issue waits for something unmet: an open issue, a cut, a time.
    #[serde(default)]
    pub blocked: bool,
    /// Its background processes, outside any heavy slot of its own.
    #[serde(default)]
    pub background: Vec<Background>,
    /// Its harness ran in its session before: its brief reached it, or its
    /// session files hold a turn. Not up now, it fell (a reboot reopened
    /// its terminal at a shell, its program exited), and nothing typed
    /// reaches it again.
    #[serde(default)]
    pub ran: bool,
    /// Where the evidence of its processes goes, should it be hot.
    pub evidence: String,
    pub settings: Settings,
    /// Awake clock ms at this observation; `None` falls back to wall-clock `now`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake: Option<i64>,
    /// OS sleep ms elapsed between `Sight::Closed(Some(at))` and `now`, so a
    /// session file's wall-clock close time does not charge OS sleep to silence.
    #[serde(default)]
    pub slept_since_closed: i64,
}

// Records one observation of a worker and decides on it: its clocks
// (over its share, quiet in an open turn) start or stop, and a rule
// past its bound sends it to the watch or ends it.
command!(Observe, "worker.observe", Workers, Observation, |p| p.worker, |s, p, now| {
    if s.started.is_none() {
        return no("no_worker", "no such worker");
    }
    Ok(match &s.wait {
        _ if s.status == Status::Ended => Vec::new(),
        Waiting::Parked(Behind::Watch) | Waiting::Limited { .. } => Vec::new(),
        // Its engine spent, or its harness fell, even waiting for the watch: the watch cannot type at it.
        wait => match spent(s, &p.sight, now.0).or_else(|| fell(s, p, now.0)) {
            Some(events) => events,
            None if *wait == Waiting::Watch => Vec::new(),
            None => judge(s, p, now.0),
        },
    })
});

/// What `sight` makes of worker `w` at `now` if it says its engine is
/// spent: its account used up, or at its limit (landing, it is left to its
/// landing); `None` if it says neither.
fn spent(w: &Worker, sight: &Sight, now: i64) -> Option<Vec<WorkerEvent>> {
    Some(match sight {
        Sight::Quota(said, until) => {
            vec![WorkerEvent::UsedUp { said: said.clone(), until: until.unwrap_or(now + QUOTA_REST_MS) }]
        }
        Sight::Limit { .. } if matches!(w.status, Status::Landing | Status::Finishing) => Vec::new(),
        Sight::Limit { said, until, goes_on, .. } => {
            vec![WorkerEvent::WorkerLimited(Limit { said: said.clone(), until: *until, at: now, goes_on: *goes_on })]
        }
        _ => return None,
    })
}

use crate::when::awake_elapsed as elapsed_awake;

fn since_start(w: &Worker, o: &Observation, now: i64) -> i64 {
    let (started, started_awake) = w.started.as_ref().map_or((now, None), |st| (st.at, st.awake_at));
    elapsed_awake(started, started_awake, now, o.awake)
}

/// What `o` makes of worker `w` at `now` if its harness ran and is not up
/// `UP_BOUND_MS` after its start: it fell, and is started again (a landing
/// or a finish in flight is left to it); `None` otherwise.
fn fell(w: &Worker, o: &Observation, now: i64) -> Option<Vec<WorkerEvent>> {
    match &o.sight {
        Sight::Down(why)
            if o.ran
                && since_start(w, o, now) > UP_BOUND_MS
                && matches!(w.status, Status::Working | Status::Waiting) =>
        {
            Some(vec![WorkerEvent::HarnessFell { why: why.clone() }])
        }
        _ => None,
    }
}

/// What `o` makes of worker `w` at `now`.
fn judge(w: &Worker, o: &Observation, now: i64) -> Vec<WorkerEvent> {
    let s = &o.settings;
    let wait = |why: String| vec![WorkerEvent::WorkerWaits { why, at: now, observed: true }];
    let since_start = since_start(w, o, now);
    let screen = match &o.sight {
        Sight::Gone => return wait("its session's terminal is gone".into()),
        Sight::Quota(..) | Sight::Limit { .. } => return Vec::new(),
        Sight::Stopped(said) => return wait(format!("its harness stopped: {said}")),
        Sight::Down(why) if since_start > UP_BOUND_MS => {
            let after = minutes(since_start);
            return wait(format!("its harness is not up {after} min after it started: {why}"));
        }
        Sight::Down(_) => return Vec::new(),
        Sight::Open(h) => Some(*h),
        Sight::Closed(_) => None,
    };
    let mut events = Vec::new();
    // Its own heavy entry in flight, or its issue blocked: the silence clock waits for it.
    let held = o.heavy || o.blocked;
    let (freed_at, freed_awake) = match (held, w.heavy) {
        (true, false) => {
            events.push(WorkerEvent::HeavyHeld);
            (w.freed_at, w.freed_awake)
        }
        (false, true) => {
            events.push(WorkerEvent::HeavyFreed { at: now, awake_at: o.awake });
            (Some(now), o.awake)
        }
        _ => (w.freed_at, w.freed_awake),
    };
    // Hot: over its share for `hot_for`.
    let over = o.load.over(s);
    let (over_since, over_awake) = match (&over, w.over_since) {
        (Some(_), None) => {
            events.push(WorkerEvent::WentOver { at: now, awake_at: o.awake });
            (Some(now), o.awake)
        }
        (None, Some(_)) => {
            events.push(WorkerEvent::CameUnder);
            (None, None)
        }
        (_, since) => (since, w.over_since_awake),
    };
    if let (Some(what), Some(t)) = (&over, over_since)
        && elapsed_awake(t, over_awake, now, o.awake) >= s.ms(Time::HotFor)
    {
        events.push(WorkerEvent::WentHot { what: what.clone(), evidence: o.evidence.clone() });
        events.extend(wait(format!("hot: {what}; evidence in {}", o.evidence)));
        return events;
    }
    // Hung: quiet in an open turn on one screen past the silent bound.
    let screen = screen.filter(|_| o.quiet && w.status == Status::Working);
    let (quiet_since, quiet_awake) = match (screen, w.quiet) {
        (Some(h), Some((was, at))) if h == was => (Some(at), w.quiet_awake),
        (Some(h), _) => {
            events.push(WorkerEvent::WentQuiet { screen: h, at: now, awake_at: o.awake });
            (Some(now), o.awake)
        }
        (None, Some(_)) => {
            events.push(WorkerEvent::Stirred);
            (None, None)
        }
        (None, None) => (None, None),
    };
    if let Some(t) = quiet_since
        && let hung_ms = elapsed_awake(t, quiet_awake, now, o.awake)
        && hung_ms > s.ms(Time::SilentBound)
    {
        let mins = minutes(hung_ms);
        events.extend(wait(format!(
            "hung for {mins} min: its turn is open, its processes use next to no CPU and its screen has not changed"
        )));
        return events;
    }
    // Silent: its turn closed, no done and nothing holding it, past the bound;
    // or stuck: no background process of its own, nor any beneath one, moved for the stall bound.
    if let Sight::Closed(at) = o.sight
        && !held
        && w.status == Status::Working
    {
        let stall = s.ms(Time::StallBound);
        let stuck: Vec<String> = o.background.iter().filter(|b| b.still_ms >= stall).map(Background::line).collect();
        let stuck_text = if stuck.is_empty() {
            String::new()
        } else {
            format!(
                "; its background processes that gained no CPU time for {} min: {}",
                minutes(stall),
                stuck.join("; ")
            )
        };
        let since_ms = elapsed_awake(w.since, w.since_awake, now, o.awake);
        let freed_ms = freed_at.map(|f| elapsed_awake(f, freed_awake, now, o.awake));
        let closed_ms = at.map(|c| (now - c - o.slept_since_closed).max(0));
        let idle_ms = [Some(since_ms), freed_ms, closed_ms].into_iter().flatten().min().unwrap_or(0);
        let (declared, mins) = (w.wait.declared(), minutes(idle_ms));
        let past_declared = declared.is_none_or(|d| d.awake_until.zip(o.awake).map_or(now > d.until, |(au, a)| a > au));
        if !stuck.is_empty() && stuck.len() == o.background.len() {
            match remedy(&o.background, &w.readers_ended, stall, now, o.awake) {
                Remedy::End(b, shell) => {
                    let ended = ReaderEnded { pid: b.pid, command: b.shown(), shell, at: now, awake_at: o.awake };
                    events.push(WorkerEvent::ReaderEnded(ended));
                }
                Remedy::Wait => {}
                Remedy::Watch => events.extend(wait(format!(
                    "stuck: its turn closed {mins} min ago without `factorium worker done`, and nothing of it moves{stuck_text}"
                ))),
            }
        } else if idle_ms > s.ms(Time::SilentBound) && past_declared {
            let past = declared.map_or(String::new(), |d| {
                format!(", past the {} min wait it declared for: {}", minutes(d.until - d.at), d.why)
            });
            events.extend(wait(format!("silent for {mins} min without `factorium worker done`{past}{stuck_text}")));
        }
    }
    events
}

/// What an observation decided, for the app to carry out.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// Nothing to do.
    Fine,
    /// It waits for the watch, and why; hot, its processes' evidence is
    /// written where the observation said.
    Waits { why: String, hot: Option<String> },
    /// Its account is used up, as its screen said: the account rests until
    /// then (ms), and the worker ends.
    UsedUp { said: String, until: i64 },
    /// Its engine is at its limit, as its screen said, until then (ms): it
    /// waits, parked until the reset, and its account or harness starts no
    /// worker before it.
    Limited { said: String, until: i64 },
    /// Its harness ran and is not up: why. It ends, keeping its worktree,
    /// and its issue starts again, resumed there.
    Fell { why: String },
    /// Its background shell waits on this stdin reader: it is ended, and
    /// the worker told.
    EndReader(ReaderEnded),
}

impl Verdict {
    /// The verdict the events `Observe` recorded carry.
    pub fn of(events: &[Event]) -> Verdict {
        let mut hot = None;
        for e in events {
            match crate::tracker::decode(e) {
                Ok(WorkerEvent::WentHot { evidence, .. }) => hot = Some(evidence),
                Ok(WorkerEvent::UsedUp { said, until }) => return Verdict::UsedUp { said, until },
                Ok(WorkerEvent::HarnessFell { why }) => return Verdict::Fell { why },
                Ok(WorkerEvent::ReaderEnded(r)) => return Verdict::EndReader(r),
                Ok(WorkerEvent::WorkerLimited(l)) => return Verdict::Limited { said: l.said, until: l.until },
                Ok(WorkerEvent::WorkerWaits { why, .. }) => return Verdict::Waits { why, hot },
                _ => {}
            }
        }
        Verdict::Fine
    }
}

/// A stdin reader factorium ended, kept on its worker.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReaderEnded {
    pub pid: u32,
    pub command: String,
    /// The top of its tree: the shell the worker's engine started.
    pub shell: u32,
    /// When, in ms.
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake_at: Option<i64>,
}

/// What is done of a worker none of whose background processes moves.
enum Remedy<'a> {
    /// This reader, beneath this shell, is ended.
    End(&'a Background, u32),
    /// A reader was ended within the bound: its tree has until then to move.
    Wait,
    /// The watch's to see to.
    Watch,
}

/// The remedy at `now` for `stuck`, every background process of a worker,
/// `ended` the readers ended for it before: the watch, unless each tree is
/// one line of processes down to a reader that waits on an open stdin. A
/// tree whose reader was ended before is not freed twice: it goes to the
/// watch `bound` ms after.
fn remedy<'a>(stuck: &'a [Background], ended: &[ReaderEnded], bound: i64, now: i64, awake: Option<i64>) -> Remedy<'a> {
    let beneath = |pid: u32| stuck.iter().filter(move |b| b.ppid == pid);
    let mut last: Option<&ReaderEnded> = None;
    let mut next = None;
    for leaf in stuck.iter().filter(|b| beneath(b.pid).next().is_none()) {
        let mut top = leaf;
        while let Some(up) = stuck.iter().find(|b| b.pid == top.ppid) {
            if beneath(up.pid).count() > 1 {
                return Remedy::Watch;
            }
            top = up;
        }
        if !leaf.stdin_open || !reads_stdin(&leaf.command) {
            return Remedy::Watch;
        }
        match ended.iter().rfind(|e| e.shell == top.pid) {
            Some(e) => last = last.filter(|prev| prev.at >= e.at).or(Some(e)),
            None => next = next.or(Some((leaf, top.pid))),
        }
    }
    match (next, last) {
        (Some((leaf, shell)), _) => Remedy::End(leaf, shell),
        (None, Some(e)) if elapsed_awake(e.at, e.awake_at, now, awake) < bound => Remedy::Wait,
        _ => Remedy::Watch,
    }
}

/// Whether `command`, as `ps` shows it, reads its standard input and no
/// file: a `cat`, `tail` or `grep` that names none, or a `python -`. One
/// it cannot tell of (a long option, a `tail -f`, a `grep -r`) is none.
pub fn reads_stdin(command: &str) -> bool {
    let mut words = command.split_whitespace();
    let program = words.next().unwrap_or_default().rsplit('/').next().unwrap_or_default().to_lowercase();
    let args: Vec<&str> = words.filter(|w| !w.starts_with("--color")).collect();
    if let Some(version) = program.strip_prefix("python") {
        let script = args.iter().position(|a| *a == "-" || !a.starts_with('-'));
        return version.chars().all(|c| c.is_ascii_digit() || c == '.')
            && script.is_some_and(|i| args[i] == "-" && !args[..i].iter().any(|a| a.contains(['c', 'm'])));
    }
    let (valued, other) = match program.as_str() {
        "cat" => ("", ""),
        "tail" => ("bcn", "fFr"),
        "grep" | "egrep" | "fgrep" => ("ABCDdefm", "rR"),
        _ => return false,
    };
    let Some((flags, operands)) = parsed(&args, valued) else { return false };
    let mut files = operands.iter();
    let pattern = !program.ends_with("grep") || flags.contains(['e', 'f']) || files.next().is_some();
    pattern && !flags.contains(|c| other.contains(c)) && files.all(|f| *f == "-")
}

/// The short options of `args`, and its operands: an option of `valued`
/// takes the rest of its word, or the next, as its value. `None`: it has a
/// long option, whose value cannot be told from an operand.
fn parsed<'a>(args: &[&'a str], valued: &str) -> Option<(String, Vec<&'a str>)> {
    let (mut flags, mut operands) = (String::new(), Vec::new());
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.strip_prefix('-') {
            None | Some("") => operands.push(*arg),
            Some(long) if long.starts_with('-') => return None,
            Some(short) => {
                let value = short.find(|c| valued.contains(c));
                flags.push_str(value.map_or(short, |i| &short[..=i]));
                if value.is_some_and(|i| i + 1 == short.len()) {
                    args.next();
                }
            }
        }
    }
    Some((flags, operands))
}
