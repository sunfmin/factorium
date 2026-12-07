//! doctor: the findings computed from what the database holds and the
//! host's reading, each with how to fix it. It is the watch's look and the
//! owner's view.

use serde::{Deserialize, Serialize};

use crate::admission::Reading;
use crate::daemon::Daemon;
use crate::declared::Kind;
use crate::fits::{self, Fitted};
use crate::heavy::{HOST, LineJob, Queue, Repair};
use crate::idle::{Idle, Run};
use crate::line::{self, Line, Move};
use crate::settings::{Setting, Settings, Time};
use crate::watch::Found;

/// What doctor reads.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Seen {
    /// Workers that wait for the watch.
    pub waiting: Vec<WaitingSeen>,
    /// Each listed checkout's proving line.
    pub lines: Vec<LineSeen>,
    /// Workers asking to land, oldest ask first, as the lander takes them.
    pub landing: Vec<LandingSeen>,
    /// The heavy-command queue.
    pub queue: Queue,
    /// Admission held, since when (ms) and why, as the watch keeps it.
    pub held: Option<(i64, String)>,
    /// The kind of what holds it, none if noted before kinds were kept.
    pub held_kind: Option<crate::start::Kind>,
    /// Projections with dead letters, and how many each has.
    pub dead_letters: Vec<(String, usize)>,
    /// The owner's part of the watch's reports not yet seen.
    pub human: Vec<String>,
    /// The daemon: what it could not find at start, its failing ticks.
    pub daemon: Daemon,
    /// Orca terminals titled as factorium's that no live worker or the
    /// watch holds.
    pub orphans: Vec<Terminal>,
    /// Terminals factorium closed that Orca refused to close or lists
    /// still.
    pub unclosed: Vec<Unclosed>,
    /// Live workers' sessions past their first turn whose home holds no
    /// session file of their worktree.
    pub unrecorded: Vec<Unrecorded>,
    /// Workers' worktrees that no open issue's attempt owns.
    pub orphaned: Vec<Orphaned>,
    /// The line's work dirs whose job is gone, kept as they hold commits
    /// found nowhere else.
    pub kept_dirs: Vec<KeptDir>,
    /// The start's verdict on each ready issue no worker holds, of listed
    /// checkouts, in the order they start.
    pub ready: crate::start::Verdicts,
    /// The host's reading, as the tick reads it.
    pub reading: Reading,
    /// Why stablehand, the accounts' one home, cannot be asked which account
    /// a session starts on, if it cannot: no worker starts then.
    pub stablehand: Option<StablehandSeen>,
    /// The kit's commands stablehand refused when they moved to it, of the
    /// engines it keeps no command for yet.
    pub unmoved: Vec<(String, crate::kit::Refused)>,
    /// The running entries holding a named resource whose holder is gone,
    /// and why: a command's waiter died, or its worker ended.
    pub holders_gone: Vec<(factum_core::Uuid, String)>,
    /// The workers of the queue's give-backs that have ended: none of them
    /// will run on the resource again.
    pub given_back_ended: Vec<factum_core::Uuid>,
    /// Notices to the owner, and their cards' replacements, that fail to send, by key.
    pub notices_failing: std::collections::BTreeMap<crate::notice::Key, crate::notice::Failing>,
    /// The owner chat's last turn, failed, until one goes well; none while it is off.
    pub owner_chat_failed: Option<crate::owner_chat::Failed>,
    /// The host's memory guard's kills of the last [`KILL_SHOWN`], as its log says them.
    pub kills: Vec<crate::memguard::Kill>,
    /// Why the host's log could not be read for those kills; none, read.
    pub kills_unread: Option<String>,
    /// The daemon's children that ended and that it has not reaped.
    pub zombies: usize,
}

/// stablehand, as a start asks it, failing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StablehandSeen {
    /// Whether it is on the PATH at all.
    pub found: bool,
    /// What failed: the command and what it answered.
    pub why: String,
}

/// A work dir of the line whose job is gone, kept: the commits it holds
/// that no branch, tag or remote-tracking ref holds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KeptDir {
    pub name: String,
    pub path: String,
    pub commits: Vec<String>,
}

/// A worker's worktree that no open issue's attempt owns, and why.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Orphaned {
    pub checkout: String,
    /// Its issue's number and its attempt, as its branch names them.
    pub number: u64,
    pub attempt: u32,
    pub path: String,
    pub branch: String,
    /// The branch removing it keeps what it holds on.
    pub kept: String,
    pub why: String,
    /// The git worktrees nested in it that discard cannot remove, each as
    /// `<path>: <why>`: they hold work, which is kept where it is.
    #[serde(default)]
    pub nested: Vec<String>,
}

/// A worker that waits for the watch.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WaitingSeen {
    pub worker: String,
    /// checkout#number.
    pub issue: String,
    pub why: String,
    /// The comments on its issue since it started waiting.
    pub heard: Vec<String>,
    /// Parked behind what its issue waits for: what of that is not met.
    /// While any is not, it is no finding: the watch decided already.
    #[serde(default)]
    pub parked: Vec<Unmet>,
    /// Parked until its engine's limit resets, then (ms): no finding.
    pub limited: Option<i64>,
    /// When it ran `worker done` while it waited, refused: a finding of its
    /// own, whether or not it is parked, so the watch hears at once.
    #[serde(default)]
    pub done_refused: Option<i64>,
}

/// What a parked worker's issue waits for, not met: as the CLI names it,
/// and why it is waited for (none for its time).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Unmet {
    pub on: String,
    pub why: Option<String>,
}

/// A worker asking to land.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LandingSeen {
    pub worker: String,
    pub checkout: String,
    pub number: u64,
    /// Since when it asks, ms.
    pub since: i64,
    /// Its issue is marked urgent: it lands ahead of those that are not.
    #[serde(default)]
    pub urgent: bool,
}

/// An Orca terminal: its handle and title.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Terminal {
    pub handle: String,
    pub title: String,
}

/// A live worker whose session has run a turn (it asked to land or to
/// finish, or waits for the watch), yet the home its session files are read
/// under holds none of its worktree: each prompt it takes is looked for
/// where it does not write.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Unrecorded {
    pub worker: String,
    /// checkout#number.
    pub issue: String,
    pub harness: String,
    /// The home its session files are read under, and its worktree.
    pub home: String,
    pub worktree: String,
}

/// A terminal factorium closed that is not closed, and why.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Unclosed {
    pub handle: String,
    pub title: String,
    pub why: String,
}

/// A checkout's proving line as doctor reads it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LineSeen {
    pub checkout: String,
    pub line: Line,
    /// Whether its base declares a cut.
    pub cuts: bool,
    /// Its local base, where it cannot follow origin's.
    pub stuck: Option<Stuck>,
    /// Its idle work's last run.
    pub idle: Idle,
    /// Its idle work is off on this host: a red last run is no finding.
    pub idle_off: bool,
    /// The mutants issue its promotion waits for, while it is open: its
    /// number, and when the wait ends (ms), `mutants_bound` after its filing.
    pub mutants: Option<(u64, i64)>,
    /// The fits configured at its base's root, and whether its gate runs each.
    pub fits: Vec<Fitted>,
    /// Its promotion and its cut in flight, each as its lock says.
    pub moving: Vec<line::InFlight>,
}

/// A checkout's local base behind origin's that is not fast-forwarded,
/// because something of it would be lost.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Stuck {
    pub base: String,
    /// The checkout's path.
    pub path: String,
    /// Commits of origin's base it lacks.
    pub behind: u64,
    /// Its own commits, not on origin's base.
    pub ours: u64,
    /// Whether it is checked out over changes not committed.
    pub dirty: bool,
}

pub fn findings(seen: &Seen, s: &Settings, now: i64) -> Vec<Found> {
    let mut f = Vec::new();
    // One that ran done while it waited says its work is committed: an
    // episode of its own, so a round starts at once, not `round_again` after
    // its waiting episode's last.
    for WaitingSeen { worker: id, issue, why, heard, .. } in seen.waiting.iter().filter(|w| w.done_refused.is_some()) {
        f.push(Found {
            key: format!("worker:{id}:done"),
            what: format!(
                "worker {id} on {issue} ran `factorium worker done` while it waited, refused: it says its work \
                 is committed. It waits because: {why}"
            ),
            fix: "read its worktree and the comments on its issue; if its work is done, `factorium watch restart` \
                  it (then it runs done again), else restart it told what is left, or leave its issue to a person \
                  (`issue wait-for-human`)"
                .into(),
            heard: heard.clone(),
            quiet: false,
        });
    }
    let guard = kills(seen);
    for WaitingSeen { worker: id, issue, why, heard, .. } in
        seen.waiting.iter().filter(|w| w.done_refused.is_none() && w.parked.is_empty() && w.limited.is_none())
    {
        f.push(Found {
            key: format!("worker:{id}"),
            what: format!("worker {id} on {issue} waits: {why}"),
            fix: "read its terminal and worktree and the comments on its issue; fix what stops it, then \
                  `factorium watch restart` or `tell` it, or leave its issue to a person (`issue wait-for-human`)"
                .into(),
            heard: heard.clone(),
            quiet: false,
        });
    }
    let mut add = |key: String, what: String, fix: &str| f.push(Found::new(key, what, fix));
    for LineSeen { checkout, line, stuck, idle, idle_off, fits, .. } in &seen.lines {
        for Found { key, what, fix, .. } in fits::unrun(checkout, fits) {
            add(key, what, &fix);
        }
        if let Some(Stuck { base, path, behind, ours, dirty }) = stuck {
            let why = if *dirty {
                "it is checked out over changes not committed".to_string()
            } else {
                format!("it has {ours} commits of its own")
            };
            add(
                format!("base:{checkout}"),
                format!("{checkout}: local {base} in {path} is {behind} commits behind origin/{base}, and {why}"),
                "commit or put aside the changes, or merge or rebase its own commits onto origin's; the next tick \
                 fast-forwards it. factorium never resets it",
            );
        }
        if let Some((tip, why)) = &line.red {
            add(
                format!("promotion:{checkout}:{tip}"),
                format!("{checkout}: the slow gate is red on proving tip {tip}: {why}"),
                "find the landing that broke it; open an issue to fix it, or hold landings with `factorium hold`",
            );
        }
        if let Some(Run { tip, tail, .. }) = idle.red().filter(|_| !idle_off) {
            add(
                format!("idle:{checkout}:{tip}"),
                format!("{checkout}: its idle work is red on base tip {tip}: {tail}"),
                "find what on the base broke it; open an issue to fix it. The next idle run, once `every` has \
                 passed, tries again",
            );
        }
        if let Some(f @ line::CutFailure { version, why, .. }) = &line.cut_failed
            && f.retry_at(s.ms(Time::CutRetry)).is_none()
        {
            let first = f.earlier.as_ref().map_or(String::new(), |e| format!(" twice: first: {e}; then"));
            add(
                format!("cut:{checkout}:{version}"),
                format!("{checkout}: cutting {version} failed{first}: {why}"),
                "fix the step that failed (an issue if it is the repo's); each tick reads it back and clears this once it \
                 holds; the next promotion of a newer commit owes the cut again, or a cut by hand tries it now",
            );
        }
    }
    if !seen.queue.halt.is_empty() {
        let by = seen.queue.halt.join(", ");
        add(
            format!("halt:{by}"),
            format!(
                "urgent {by} goes first: its heavy commands start ahead of those not urgent, and one not urgent \
                 that runs is cut short only while an urgent one waits with no room for it; with none waiting the \
                 rest start by the ordinary order and room; workers start as admission allows, and landings, \
                 promotions and cuts go on, behind the urgent issue's heavy commands"
            ),
            "nothing to do while it works: once it lands, or is closed or `issue edit --no-urgent`, the next tick \
             lifts it",
        );
    }
    for (key, failing) in &seen.notices_failing {
        let (min, listener) = ((now - failing.since) / 60_000, key.listener());
        if now - failing.since < s.ms(if listener { Time::ListenBound } else { Time::NoticeBound }) {
            continue;
        }
        let (what, fix) = match listener {
            true => (
                format!(
                    "the owner's answers on Feishu are not heard: {key} has not been ready for {min} min; lark-cli \
                     said: {}",
                    failing.said
                ),
                "do what lark-cli said (its login: `lark-cli auth status`; another consumer of the same event, which \
                 Feishu allows one of: `lark-cli event status`); each tick starts it again. Until it runs, the owner's \
                 taps fail in his client and his replies are listed from his chat once it does",
            ),
            false => (
                format!(
                    "the notice {key} to the owner has failed for {min} min, {} tries; lark-cli answered: {}",
                    failing.tries, failing.said
                ),
                "do what lark-cli's answer says (its login: `lark-cli auth status`; the owner's open_id: the setting \
                 `feishu_owner`); each tick tries it again",
            ),
        };
        add(format!("notice:{key}"), what, fix);
    }
    if let Some(f) = &seen.owner_chat_failed {
        add(
            "owner_chat".into(),
            format!("the owner chat's last turn failed {} min ago, and he was told: {}", (now - f.at) / 60_000, f.why),
            "do what its error says (the account: `stablehand status`; the directory: the setting `owner_chat_dir`); \
             the next turn that goes well clears this",
        );
    }
    stalls(seen, s, now, &mut add);
    resources(seen, s, now, &mut add);
    if let Some((since, why)) = &seen.held
        && now - since >= s.ms(Time::HeldFor)
    {
        let kind = seen.held_kind.map_or("admission", |k| k.name());
        add(
            format!("held:{kind}"),
            format!("admission held for {} min: {why}", (now - since) / 60_000),
            "find what holds the resource: a hot process, a full disk; free it",
        );
    }
    if let Some(StablehandSeen { found, why }) = &seen.stablehand {
        let fix = match found {
            false => "install it: `brew install sunfmin/tap/stablehand`; the next tick asks it again".to_string(),
            true => format!("do what its answer says ({why}); the next tick asks it again"),
        };
        add(
            "stablehand".into(),
            format!("stablehand cannot say which account a session starts on, so no worker of the kit starts: {why}"),
            &fix,
        );
    }
    for (engine, crate::kit::Refused { command, why }) in &seen.unmoved {
        add(
            format!("kit:unmoved:{engine}"),
            format!(
                "the kit's command for {engine}, `{command}`, was not moved to stablehand, which refused it: {why}; \
                 {engine} starts on its bare program"
            ),
            &format!("keep a command for it that stablehand takes: `stablehand command set '{engine}=<command>'`"),
        );
    }
    for program in &seen.daemon.missing {
        add(
            format!("missing:{program}"),
            format!("the daemon cannot find `{program}` on its PATH: {}", seen.daemon.path),
            "install it, or put its directory on the service's PATH (run `factorium service install` from a shell \
             that finds it); the daemon checks again when it starts",
        );
    }
    for (dir, lacking) in &seen.daemon.roles {
        let fixes: Vec<String> = lacking.fixes().iter().map(|f| format!("`{f}`")).collect();
        let fixes =
            if fixes.is_empty() { String::new() } else { format!("run what rolesmith gives: {}; ", fixes.join(", ")) };
        add(
            format!("role:{dir}"),
            format!("role {dir} lacks what its workers need, so no worker starts with it: {}", lacking.what()),
            &format!(
                "{fixes}`rolesmith doctor --project {dir}` passes once all is there; the daemon checks again before \
                 each start with it, and starts its issues then"
            ),
        );
    }
    if let Some(failing) = &seen.daemon.failing
        && failing.ticks >= s.get(Setting::TickFailuresMax)
    {
        add(
            "daemon:ticks".into(),
            format!("the daemon's last {} ticks failed: {}", failing.ticks, failing.error),
            "find what the error names (a program, a repo, the database) and fix it; daemon.log has every tick",
        );
    }
    if let Some(slow) = seen.daemon.slow.as_ref().filter(|s| s.stands()) {
        add(
            format!("daemon:slow-tick:{}", slow.longest.step),
            format!(
                "a daemon tick took {} s, past half the hang bound, {} min ago; it spent {} s in {}{}",
                slow.took_ms / 1000,
                (now - slow.at) / 60_000,
                slow.longest.ms / 1000,
                slow.longest.step,
                slow.error.as_ref().map(|e| format!("; the tick failed: {e}")).unwrap_or_default()
            ),
            "find what that step waits for (a child process, the network, a lock: `sample` the daemon while it \
             runs) and move it beside the ticks, as the lines' gates are; twice as slow reads as a hung daemon",
        );
    }
    if let Some(r) = &seen.daemon.rolled_back {
        add(
            "daemon:rollback".into(),
            format!("the daemon went back from factorium {} to {}: its ticks failed: {}", r.from, r.to, r.error),
            &format!(
                "{} cannot run here: fix what the error names and cut a newer version; the daemon swaps to that \
                 once Homebrew links it, never to {} again",
                r.from, r.from
            ),
        );
    }
    if let Some(r) = &seen.daemon.refused {
        let (links, runs) = match &r.back {
            Some(back) => (
                "which Homebrew linked",
                format!(
                    "Homebrew's link is put back to factorium {back}, which the daemon runs, and the keg of {} kept",
                    r.version
                ),
            ),
            None => ("which Homebrew links", "the old binary runs on".into()),
        };
        add(
            format!("daemon:refused:{}", r.version),
            format!("the daemon does not swap to factorium {}, {links}: {}", r.version, r.why),
            &format!(
                "{runs}; fix what the error names (the copy it names is kept for a look) and cut a \
                 newer version; the daemon swaps to that once Homebrew links it and it proves, never to {}",
                r.version
            ),
        );
    }
    if seen.zombies > ZOMBIES_MAX {
        add(
            "daemon:zombies".into(),
            format!(
                "the daemon has {} zombie children: processes it started that ended and that it never reaped; each \
                 holds a pid until the daemon ends",
                seen.zombies
            ),
            "find which spawn leaves its child unwaited (`ps -axo pid,ppid,stat,etime,comm` lists them, with when \
             each started) and wait on it; `factorium stop` and `factorium service install` clears them meanwhile",
        );
    }
    if let Some(why) = seen.daemon.upgrade.as_ref().and_then(|u| u.failed.as_ref()) {
        add(
            "daemon:upgrade".into(),
            format!("the daemon could not upgrade its own formula from the tap: {why}"),
            "fix what brew says (the network, the tap, a lock); the daemon tries again each `upgrade_every`, and \
             a try that works ends this",
        );
    }
    for (p, n) in &seen.dead_letters {
        add(
            format!("dead:{p}"),
            format!("projection {p} has {n} dead letters"),
            "a code fix; the daemon retries them at its next start or swap",
        );
    }
    for Terminal { handle, title } in &seen.orphans {
        add(
            format!("orphan:{handle}"),
            format!("Orca terminal {handle} ({title}) is factorium's, but no live worker or the watch holds it"),
            &format!("close it: `orca terminal close --terminal {handle}`"),
        );
    }
    for Orphaned { path, branch, kept, why, nested, .. } in &seen.orphaned {
        let (held, first) = match nested.is_empty() {
            true => (String::new(), ""),
            false => (
                format!("; a worktree nested in it holds work: {}", nested.join("; ")),
                "first move or remove that, then ",
            ),
        };
        add(
            format!("worktree:{path}"),
            format!("worktree {path} ({branch}) is a worker's, but no open issue's attempt owns it: {why}{held}"),
            &format!(
                "{first}remove it: `factorium discard {path}`. What it holds that is nowhere else is kept on \
                 `{kept}`"
            ),
        );
    }
    for KeptDir { name, path, commits } in &seen.kept_dirs {
        add(
            format!("work_dir:{path}"),
            format!(
                "work dir {path} ({name}) is the line's, its job is gone, and it holds commits found nowhere else: {}",
                commits.join("; ")
            ),
            &format!(
                "keep what you need of it on a branch (`git -C {path} branch <name> HEAD`), then remove it: \
                 `orca worktree rm --worktree path:{path} --force`"
            ),
        );
    }
    for Unrecorded { worker, issue, harness, home, worktree } in &seen.unrecorded {
        add(
            format!("unrecorded:{worker}"),
            format!(
                "worker {worker} on {issue} has run a turn, yet {home}, where its {harness} session's files are read, \
                 holds none of {worktree}: each message Orca's look does not see taken is called missed, and a \
                 restart never resumes it"
            ),
            "find where its session writes (the home its terminal's line gives it) and open an issue on factorium: \
             `Harness::home` must answer that home. Meanwhile read its screen for what it took",
        );
    }
    for Unclosed { handle, title, why } in &seen.unclosed {
        add(
            format!("unclosed:{handle}"),
            format!("factorium closed Orca terminal {handle} ({title}), and it is not closed: {why}"),
            &format!("close it: `orca terminal close --terminal {handle}`"),
        );
    }
    f.extend(guard);
    f
}

/// How long a kill by the host's memory guard stays a finding, ms.
pub const KILL_SHOWN: i64 = 3_600_000;

/// How many zombie children the daemon may have before doctor names them: a
/// child it waits on is one for a moment at most.
pub const ZOMBIES_MAX: usize = 3;

/// Each process the host's memory guard named in the last [`KILL_SHOWN`],
/// one finding however often it was named (ADR 0065): what it killed, and
/// the heavy commands that ran then and run still. One that touches no heavy
/// command and names no factorium process is quiet: the watch starts no
/// round for it.
fn kills(seen: &Seen) -> Vec<Found> {
    let mut f = Vec::new();
    if let Some(why) = &seen.kills_unread {
        f.push(Found::new(
            "memguard:unread".into(),
            format!("{}; reds name no kill of it while this lasts", crate::memguard::unread(why)),
            "access to the host's log is the owner's to give (a user in admin reads it); factorium does not get \
             round it. This clears at the first read that goes well",
        ));
    }
    for p in crate::memguard::processes(&seen.kills) {
        let ran = seen.queue.running().filter(|e| e.started_at.is_some_and(|t| t <= p.last.at));
        let ran: Vec<String> = ran.map(|e| format!("`{}`", e.ask.what.chars().take(80).collect::<String>())).collect();
        let command: String = p.first.command.chars().take(200).collect();
        let found = Found::new(
            format!("memguard:{}:{}", p.first.pid, p.first.program()),
            format!(
                "the host's memory guard killed {}: {command}; heavy commands that ran then and run still: [{}]",
                p.line(),
                ran.join(", ")
            ),
            "a red of a run it killed names the kill; nothing to undo. Kills that come again: the setting \
             `memory_used_max_mib` holds starts under the guard's bound, once the owner gives its measure. A kill \
             that did not take is the host's (its process is shielded or ignores the signal), not factorium's",
        );
        f.push(Found { quiet: ran.is_empty() && !command.contains("factorium"), ..found });
    }
    f
}

/// How long a resource given back because its holder died stays a finding, ms.
const GIVEN_BACK_SHOWN: i64 = 3_600_000;

/// A named resource whose holder is gone, whose worker ended, or that it
/// holds past the time it declared; one factorium gave back, for an hour,
/// while its worker lives and has not run on it again (the queue keeps a
/// give-back only until then).
fn resources(seen: &Seen, s: &Settings, now: i64, add: &mut impl FnMut(String, String, &str)) {
    let q = &seen.queue;
    let min = |ms: i64| ms / 60_000;
    let unqueue = "read its worker's terminal and issue; if it no longer holds it for anyone, take it off with \
                   `factorium unqueue <entry>`: the resource goes to the next waiting for it";
    let all = q.resources(now, s.order());
    for e in q.running() {
        let named: Vec<&str> = e.asks().into_iter().filter(|r| *r != HOST).collect();
        if named.is_empty() {
            continue;
        }
        let worker = e.ask.asker.worker().map_or(String::new(), |w| format!(", worker {w}"));
        let by = format!("`{}` (entry {}{worker})", e.ask.what, e.ask.id);
        let waiting: usize = all.iter().filter(|r| named.contains(&r.name.as_str())).map(|r| r.waiting.len()).sum();
        let why = if let Some((_, gone)) = seen.holders_gone.iter().find(|(id, _)| *id == e.ask.id) {
            Some(format!("and {gone}; the next tick gives it back"))
        } else {
            e.until().filter(|u| now > *u).map(|u| format!("past the time it declared, by {} min", min(now - u)))
        };
        if let Some(why) = why {
            add(
                format!("resource:{}", e.ask.id),
                format!("{} held by {by}, {why}; {waiting} waiting for it", named.join(" and ")),
                unqueue,
            );
        }
    }
    for (name, d) in &q.down {
        let declared = s.resources.get(name);
        let probe = declared.and_then(|r| r.probe.as_deref()).unwrap_or_default();
        let repair = match (&d.repair, declared.and_then(|r| r.repair.as_deref())) {
            (None, None) => "it declares no repair".to_string(),
            (None, Some(_)) => format!("its repair waits, as {} holds it and may be using it", q.held_by(name)),
            (Some(Repair { at, ended: None }), _) => format!("its repair runs, for {} min", min(now - at)),
            (Some(Repair { at, ended: Some((ok, said)) }), _) => {
                let how = if *ok { "exited 0".to_string() } else { format!("failed, {said}") };
                format!("its repair ran {} min ago and {how}, and it is still down", min(now - at))
            }
        };
        let waiting = q.waiting().filter(|e| q.down_for(e).is_some_and(|(n, _)| n == name)).count();
        add(
            format!("resource:{name}:down"),
            format!(
                "{name} is down since {} ({} min): its probe `{probe}` failed, {}; {repair}; {waiting} waiting for it",
                crate::outage::utc(d.since),
                min(now - d.since),
                d.why
            ),
            "nothing that asks for it starts until a tick's probe finds it up. While its repair runs, wait for it. \
             Held: the next tick after its holder ends repairs it, or take the holder off (`factorium unqueue \
             <entry>`). Repaired and still down, or no repair: bring it back by hand (its repair: `factorium \
             settings --resource <name>` shows it), read why it died, and tell the owner",
        );
    }
    let ended = |g: &&crate::heavy::GivenBack| g.worker.is_some_and(|w| seen.given_back_ended.contains(&w));
    for g in q.given_back.iter().filter(|g| now - g.at <= GIVEN_BACK_SHOWN && !ended(g)) {
        let worker = g.worker.map_or(String::new(), |w| format!(" of worker {w}"));
        add(
            format!("resource:{}:{}", g.entry, g.resource),
            format!(
                "{} was given back {} min ago: its holder `{}` (entry {}){worker} held it, and {}",
                g.resource,
                min(now - g.at),
                g.what,
                g.entry,
                g.why
            ),
            "read the worker's terminal and issue: what it ran on the resource may have ended unfinished; whoever \
             needs it runs it again",
        );
    }
}

/// What the line owes and has not done within its bound: a heavy queue
/// that starts nothing, a landing no fast gate runs or waits for on a line
/// that does not move, a promotion or a cut past its bound with none running.
fn stalls(seen: &Seen, s: &Settings, now: i64, add: &mut impl FnMut(String, String, &str)) {
    let q = &seen.queue;
    let stall = s.ms(Time::StallBound);
    let min = |ms: i64| ms / 60_000;
    // What waits first in the queue, named so the watch can take it off.
    let oldest = q.oldest(now);
    let head = oldest.map_or(String::new(), |e| {
        let ago = min(now - e.queued_at);
        format!("; the heavy queue's oldest waiting is `{}` (entry {}), queued {ago} min ago", e.ask.what, e.ask.id)
    });
    let unqueue = "if an entry of the heavy queue (doctor's `heavy`) does not move — its owner no longer asks for it, \
                   or it runs past the hold bound — take it off with `factorium unqueue <entry>`; an owner still \
                   alive queues again behind the rest";
    if let Some(e) = oldest {
        let waited = now - e.queued_at;
        let idle = q.running().next().is_none();
        if (idle && waited > stall) || waited > s.ms(Time::HoldBound) + stall {
            let running: Vec<String> = q.running().map(|r| format!("`{}` (entry {})", r.ask.what, r.ask.id)).collect();
            let running = if idle { "nothing runs".into() } else { format!("running: {}", running.join(", ")) };
            add(
                format!("queue:{}", e.ask.id),
                format!(
                    "the heavy queue has started nothing for {} min: {} waiting and {running}; its oldest, `{}` \
                     (entry {}), does not start",
                    min(waited),
                    q.waiting().count(),
                    e.ask.what,
                    e.ask.id
                ),
                unqueue,
            );
        }
    }
    let line_of = |c: &str| seen.lines.iter().find(|l| l.checkout == c);
    // An urgent issue's halt holds no line move: a landing that does not move is a stall during it too.
    for LandingSeen { worker: id, checkout, number, since, .. } in &seen.landing {
        let line = line_of(checkout).map(|l| &l.line);
        let held = line.is_some_and(|l| l.held.is_some());
        // Behind others on a line that moves (a landing, promotion, cut or job start) it waits its turn.
        let moved = line.and_then(|l| l.moved).max(q.started(checkout)).unwrap_or(*since).max(*since);
        // Its gate waiting in the queue, whether the queue moves is the `queue:` finding's to say.
        if held || now - moved <= stall || q.asked(checkout, LineJob::Gate(Kind::Fast)) {
            continue;
        }
        add(
            format!("landing:{id}"),
            format!(
                "{checkout}#{number} has waited {} min to land, no fast gate of {checkout} runs or waits in the heavy \
                 queue, and its line has not moved for {} min",
                min(now - since),
                min(now - moved)
            ),
            "a tick asks for the landing's gate: read in daemon.log whether the daemon ticks and what its ticks say \
             of this checkout, and fix what stops them; the next tick gates the landing",
        );
    }
    for LineSeen { checkout, line, cuts, mutants, moving, .. } in &seen.lines {
        let runs = |mv: Move| moving.iter().any(|m| m.mv == mv);
        if let (Some(o), Some(owed)) = (line.unpromoted.first(), line.owed(Move::Promote, now, &line::bounds(s)))
            && owed.overdue()
            && line.red.is_none()
            && !runs(Move::Promote)
            // Its open mutants issue, within its bound, holds the promotion back on purpose.
            && !mutants.is_some_and(|(_, until)| now < until)
        {
            add(
                format!("unpromoted:{checkout}"),
                format!(
                    "{checkout}#{} landed {} min ago and is not promoted, past the promotion bound of {} min, and \
                     no promotion runs{head}",
                    o.number,
                    min(now - owed.since),
                    min(owed.bound)
                ),
                &format!("{unqueue}; then the next tick promotes, or `factorium promote {checkout}` promotes now"),
            );
        }
        if let Some(owed) = line.owed(Move::Cut, now, &line::bounds(s))
            && owed.overdue()
            && *cuts
            && line.cut_failed.is_none()
            && !runs(Move::Cut)
        {
            add(
                format!("uncut:{checkout}"),
                format!(
                    "{checkout}: what landed {} min ago is promoted and not cut, past the cut bound of {} min, and \
                     no cut runs{head}",
                    min(now - owed.since),
                    min(owed.bound)
                ),
                &format!("{unqueue}; then the next tick cuts, or `factorium cut {checkout}` cuts now"),
            );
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
             {log}; a hung one: `sample` its pid, then `factorium stop` and `factorium service install`"
        ),
        None => format!(
            "`factorium service install` from a shell whose PATH finds its programs; if launchd lists it \
             (`launchctl list | grep factorium`: its pid and last exit), {log} says how the last daemon ended"
        ),
    };
    Found::new("daemon:none".into(), format!("no daemon runs: {why}"), &fix)
}
