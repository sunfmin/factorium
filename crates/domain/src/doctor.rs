//! doctor: the findings computed from what the database holds and the
//! host's reading, each with how to fix it. It is the watch's look and the
//! owner's view.

use serde::{Deserialize, Serialize};

use crate::fits::{self, Fitted};
use crate::idle::{Idle, Run};
use crate::line::{self, Line};
use crate::settings::{Settings, Time};
use crate::watch::Found;
use crate::{daemon, heavy, memguard, notice, owner_chat};

/// What doctor reads for its findings: each concept's own state, beside what
/// a finding reads of more than one (the lines, the landings and the queue
/// make the stalls; a kill names the queue's commands running).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Seen {
    /// Workers that wait for the watch.
    pub waiting: Vec<WaitingSeen>,
    /// Each listed checkout's proving line.
    pub lines: Vec<LineSeen>,
    /// Workers asking to land, oldest ask first, as the lander takes them.
    pub landing: Vec<LandingSeen>,
    /// The heavy-command queue, and what is read of its holders.
    pub heavy: heavy::Seen,
    /// Admission held, since when (ms) and why, as the watch keeps it.
    pub held: Option<(i64, String)>,
    /// The kind of what holds it, none if noted before kinds were kept.
    pub held_kind: Option<crate::start::Kind>,
    /// Projections with dead letters, and how many each has.
    pub dead_letters: Vec<(String, usize)>,
    /// The daemon: what it keeps, and its children not reaped.
    pub daemon: daemon::Seen,
    /// The backend CLI factorium opens on now (ADR 0070): what lists the
    /// orphans and the unclosed, and what their fixes name.
    pub backend: String,
    /// The backend's terminals titled as factorium's that no live worker or
    /// the watch holds.
    pub orphans: Vec<Terminal>,
    /// Terminals factorium closed that the backend refused to close or
    /// lists still.
    pub unclosed: Vec<Unclosed>,
    /// Live workers' sessions past their first turn whose home holds no
    /// session file of their worktree.
    pub unrecorded: Vec<Unrecorded>,
    /// Workers' worktrees that no open issue's attempt owns.
    pub orphaned: Vec<Orphaned>,
    /// The line's work dirs whose job is gone, kept as they hold commits
    /// found nowhere else.
    pub kept_dirs: Vec<KeptDir>,
    /// Directories left at the paths of the line's work dirs that the sweep does not remove.
    pub left_dirs: Vec<LeftDir>,
    /// Why stablehand, the accounts' one home, cannot be asked which account
    /// a session starts on, if it cannot: no worker starts then.
    pub stablehand: Option<StablehandSeen>,
    /// The kit's commands stablehand refused when they moved to it, of the
    /// engines it keeps no command for yet.
    pub unmoved: Vec<(String, crate::kit::Refused)>,
    /// Notices to the owner, and their cards' replacements, that fail to send, by key.
    pub notices_failing: std::collections::BTreeMap<crate::notice::Key, crate::notice::Failing>,
    /// The owner chat's last turn, failed, until one goes well; none while it is off.
    pub owner_chat_failed: Option<crate::owner_chat::Failed>,
    /// The host's memory guard's kills of the last [`memguard::KILL_SHOWN`], as its log says them.
    pub kills: Vec<memguard::Kill>,
    /// Why the host's log could not be read for those kills; none, read.
    pub kills_unread: Option<String>,
    /// Each open goal, as it stands.
    pub goals: Vec<crate::goal::Standing>,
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

/// A directory at a path of `checkout`'s work dirs that is no worktree, and why the sweep leaves
/// it: each takes one of the names the backend tries for the next work dir.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LeftDir {
    pub checkout: String,
    pub path: String,
    pub why: String,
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

/// A backend's terminal: its handle and title.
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
    /// When a landing's gate of its stack last ended green, ms, while that landing waits in the
    /// stack for the next tick to land it.
    pub green_at: Option<i64>,
}

impl LineSeen {
    /// The line's own findings: its local base stuck, its mutants unlisted, its slow gate red,
    /// its idle work red (unless off here), its cut failed past its retry.
    fn findings(&self, s: &Settings, f: &mut Vec<Found>) {
        let LineSeen { checkout, line, stuck, idle, idle_off, .. } = self;
        if let Some(Stuck { base, path, behind, ours, dirty }) = stuck {
            let why = if *dirty {
                "it is checked out over changes not committed".to_string()
            } else {
                format!("it has {ours} commits of its own")
            };
            f.push(Found::new(
                format!("base:{checkout}"),
                format!("{checkout}: local {base} in {path} is {behind} commits behind origin/{base}, and {why}"),
                "commit or put aside the changes, or merge or rebase its own commits onto origin's; the next tick \
                 fast-forwards it. factorium never resets it",
            ));
        }
        f.extend(line.unlisted.as_ref().map(|u| crate::mutants::unlisted(checkout, u)));
        if let Some((tip, why)) = &line.red {
            f.push(Found::new(
                format!("promotion:{checkout}:{tip}"),
                format!("{checkout}: the slow gate is red on proving tip {tip}: {why}"),
                "find the landing that broke it; open an issue to fix it, or hold landings with `factorium hold`",
            ));
        }
        if let Some(Run { tip, tail, .. }) = idle.red().filter(|_| !idle_off) {
            f.push(Found::new(
                format!("idle:{checkout}:{tip}"),
                format!("{checkout}: its idle work is red on base tip {tip}: {tail}"),
                "find what on the base broke it; open an issue to fix it. The next idle run, once `every` has \
                 passed, tries again",
            ));
        }
        if let Some(c @ line::CutFailure { version, why, .. }) = &line.cut_failed
            && c.retry_at(s.ms(Time::CutRetry)).is_none()
        {
            let first = c.earlier.as_ref().map_or(String::new(), |e| format!(" twice: first: {e}; then"));
            f.push(Found::new(
                format!("cut:{checkout}:{version}"),
                format!("{checkout}: cutting {version} failed{first}: {why}"),
                "fix the step that failed (an issue if it is the repo's); each tick reads it back and clears this once it \
                 holds; the next promotion of a newer commit owes the cut again, or a cut by hand tries it now",
            ));
        }
    }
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

/// Every finding, each concept's as its module supplies it, in doctor's order.
pub fn findings(seen: &Seen, s: &Settings, now: i64) -> Vec<Found> {
    let mut f = Vec::new();
    // One that ran done while it waited: an episode of its own, rounded at
    // once, not `round_again` after its waiting episode's last.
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
    for l in &seen.lines {
        f.extend(fits::unrun(&l.checkout, &l.fits));
        l.findings(s, &mut f);
    }
    f.extend(seen.goals.iter().filter_map(crate::goal::Standing::finding));
    seen.heavy.halt(&mut f);
    notice::findings(&seen.notices_failing, s, now, &mut f);
    f.extend(seen.owner_chat_failed.as_ref().map(|failed| owner_chat::finding(failed, now)));
    line::stalls(&seen.lines, &seen.landing, &seen.heavy.queue, s, now, &mut f);
    seen.heavy.resources(s, now, &mut f);
    if let Some((since, why)) = &seen.held
        && now - since >= s.ms(Time::HeldFor)
    {
        let kind = seen.held_kind.map_or("admission".into(), |k| k.name());
        f.push(Found::new(
            format!("held:{kind}"),
            format!("admission held for {} min: {why}", (now - since) / 60_000),
            "find what holds the resource: a hot process, a full disk; free it",
        ));
    }
    if let Some(StablehandSeen { found, why }) = &seen.stablehand {
        let fix = match found {
            false => "install it: `brew install sunfmin/tap/stablehand`; the next tick asks it again".to_string(),
            true => format!("do what its answer says ({why}); the next tick asks it again"),
        };
        f.push(Found::new(
            "stablehand".into(),
            format!("stablehand cannot say which account a session starts on, so no worker of the kit starts: {why}"),
            &fix,
        ));
    }
    for (engine, crate::kit::Refused { command, why }) in &seen.unmoved {
        f.push(Found::new(
            format!("kit:unmoved:{engine}"),
            format!(
                "the kit's command for {engine}, `{command}`, was not moved to stablehand, which refused it: {why}; \
                 {engine} starts on its bare program"
            ),
            format!("keep a command for it that stablehand takes: `stablehand command set '{engine}=<command>'`"),
        ));
    }
    seen.daemon.findings(s, now, &mut f);
    for (p, n) in &seen.dead_letters {
        f.push(Found::new(
            format!("dead:{p}"),
            format!("projection {p} has {n} dead letters"),
            "a code fix; the daemon retries them at its next start or swap",
        ));
    }
    for Terminal { handle, title } in &seen.orphans {
        f.push(Found::new(
            format!("orphan:{handle}"),
            format!("terminal {handle} ({title}) is factorium's, but no live worker or the watch holds it"),
            format!("close it: `{} terminal close --handle {handle}`", seen.backend),
        ));
    }
    for Orphaned { path, branch, kept, why, nested, .. } in &seen.orphaned {
        let (held, first) = match nested.is_empty() {
            true => (String::new(), ""),
            false => (
                format!("; a worktree nested in it holds work: {}", nested.join("; ")),
                "first move or remove that, then ",
            ),
        };
        f.push(Found::new(
            format!("worktree:{path}"),
            format!("worktree {path} ({branch}) is a worker's, but no open issue's attempt owns it: {why}{held}"),
            format!(
                "{first}remove it: `factorium discard {path}`. What it holds that is nowhere else is kept on \
                 `{kept}`"
            ),
        ));
    }
    for KeptDir { name, path, commits } in &seen.kept_dirs {
        f.push(Found::new(
            format!("work_dir:{path}"),
            format!(
                "work dir {path} ({name}) is the line's, its job is gone, and it holds commits found nowhere else: {}",
                commits.join("; ")
            ),
            format!(
                "keep what you need of it on a branch (`git -C {path} branch <name> HEAD`), then remove it: \
                 `{} worktree remove --path {path}`",
                seen.backend
            ),
        ));
    }
    for LeftDir { checkout, path, why } in &seen.left_dirs {
        f.push(Found::new(
            format!("work_dir:{path}"),
            format!(
                "{path} is named as a work dir of {checkout} and is no worktree: something wrote there after its job \
                 ended. The sweep leaves it, as {why}"
            ),
            "keep what you need of it and remove it; find what writes there once the job is over (a process its gate \
             left running). The backend makes no work dir once every path it tries is taken",
        ));
    }
    for Unrecorded { worker, issue, harness, home, worktree } in &seen.unrecorded {
        f.push(Found::new(
            format!("unrecorded:{worker}"),
            format!(
                "worker {worker} on {issue} has run a turn, yet {home}, where its {harness} session's files are read, \
                 holds none of {worktree}: each message the backend's look does not see taken is called missed, and a \
                 restart never resumes it"
            ),
            "find where its session writes (the home its terminal's line gives it) and open an issue on factorium: \
             `Harness::home` must answer that home. Meanwhile read its screen for what it took",
        ));
    }
    for Unclosed { handle, title, why } in &seen.unclosed {
        f.push(Found::new(
            format!("unclosed:{handle}"),
            format!("factorium closed terminal {handle} ({title}), and it is not closed: {why}"),
            format!("close it: `{} terminal close --handle {handle}`", seen.backend),
        ));
    }
    // Last: a process the guard names stays one finding however often (ADR 0065).
    memguard::findings(&seen.kills, seen.kills_unread.as_deref(), &seen.heavy.queue, &mut f);
    f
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
    Found::new("daemon:none".into(), format!("no daemon runs: {why}"), fix)
}
