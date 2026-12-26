//! The watch: one resident agent session. A look reads doctor's findings;
//! each finding is an episode while it stands, and an episode starts a
//! round — a brief, a bound, and the report the watch files — and, still
//! standing `round_again` after one ended, another, at most `rounds_max`:
//! then it is unresolved. One only the owner can mend starts one round, none
//! again while its words stay the same — even if it clears and comes back —
//! until its words change. One round runs at a time.

use std::collections::BTreeMap;

use factum_core::Aggregate;
use serde::{Deserialize, Serialize};

use crate::{command, id, no};

pub fn watch_id() -> factum_core::Uuid {
    id("watch")
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Episode {
    /// Its finding's words when it opened, or at the last look a round of it started or ran.
    pub what: String,
    pub fix: String,
    pub opened_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_awake: Option<i64>,
    /// The round it started, if any.
    pub round: Option<u64>,
    /// What was said about it since it opened: comments on a waiting
    /// worker's issue.
    pub heard: Vec<String>,
    /// How many rounds it started.
    pub rounds: u32,
    /// How its last round ended, if one did.
    pub ended: Option<RoundEnd>,
    /// It starts no round ([`Found::quiet`]).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// It starts one round, none again ([`Found::owner`]).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub owner: bool,
}

/// How an episode's round ended: when (ms), and what the watch reported;
/// `None`: it ran past its bound unreported.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RoundEnd {
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake_at: Option<i64>,
    pub report: Option<String>,
}

impl Watch {
    /// Since when (ms) a round is due and none has started: the latest of
    /// when the episode longest due became so and when the last round
    /// ended; `None`: none is due, or one runs.
    pub fn unheard_since(&self, again: i64, rounds_max: u32) -> Option<i64> {
        if self.round.is_some() {
            return None;
        }
        let due = self.episodes.values().filter_map(|e| e.due_at(again, rounds_max)).min()?;
        Some(due.max(self.last_round.as_ref().and_then(|r| r.ended).unwrap_or(0)))
    }

    /// How long (awake ms) a round has been due with none started at `(now, awake)`;
    /// `None` when no round is due or one is running.
    pub fn unheard_awake_ms(&self, now: i64, awake: i64, again: i64, rounds_max: u32) -> Option<i64> {
        if self.round.is_some() {
            return None;
        }
        let waited = self.episodes.values().filter_map(|e| e.due_awake_ms(now, awake, again, rounds_max)).max()?;
        match self.last_round.as_ref().and_then(|r| Some((r.ended?, r.ended_awake))) {
            Some((ended, ended_awake)) => Some(waited.min(crate::when::awake_since(ended, ended_awake, now, awake))),
            None => Some(waited),
        }
    }

    /// The episodes whose rounds are spent, none running: still standing,
    /// they are the owner's.
    pub fn unresolved(&self, rounds_max: u32) -> impl Iterator<Item = (&String, &Episode)> {
        let running = self.round.as_ref().map(|r| &r.episode);
        self.episodes
            .iter()
            .filter(move |(k, e)| e.ended.is_some() && e.rounds >= e.max(rounds_max) && running != Some(*k))
    }

    /// The prior report of an owner-only finding whose words match `f`.
    fn reported_owner(&self, f: &Found) -> Option<&OwnerReported> {
        f.owner.then(|| self.owner_reported.get(&f.key).filter(|r| r.what == f.what && r.fix == f.fix)).flatten()
    }
}

impl Episode {
    /// The rounds it starts at most: one if it is the owner's alone.
    fn max(&self, rounds_max: u32) -> u32 {
        if self.owner { rounds_max.min(1) } else { rounds_max }
    }

    /// It is due a round now (judged by awake time when `awake` is given).
    fn due(&self, now: i64, awake: Option<i64>, again: i64, rounds_max: u32) -> bool {
        match awake {
            Some(a) => self.due_awake_ms(now, a, again, rounds_max).is_some(),
            None => self.due_at(again, rounds_max).is_some_and(|t| now >= t),
        }
    }

    /// How long (awake ms) this episode has been due a round at `(now, awake)`;
    /// `None` when not due yet, quiet, running, or rounds spent.
    fn due_awake_ms(&self, now: i64, awake: i64, again: i64, rounds_max: u32) -> Option<i64> {
        match &self.ended {
            _ if self.quiet => None,
            _ if self.round.is_none() => {
                Some(crate::when::awake_since(self.opened_at, self.opened_awake, now, awake).max(0))
            }
            Some(e) if self.rounds < self.max(rounds_max) => {
                let since_end = crate::when::awake_since(e.at, e.awake_at, now, awake);
                (since_end >= again).then_some(since_end - again)
            }
            _ => None,
        }
    }

    /// Since when (ms) it is due a round: since it opened, none started
    /// yet; `again` (ms) after its last ended, with rounds left; `None`:
    /// quiet, its round running, or its rounds spent.
    fn due_at(&self, again: i64, rounds_max: u32) -> Option<i64> {
        match &self.ended {
            _ if self.quiet => None,
            _ if self.round.is_none() => Some(self.opened_at),
            Some(e) if self.rounds < self.max(rounds_max) => Some(e.at + again),
            _ => None,
        }
    }
}

/// How long a round may be due with none started before the watch's
/// session is taken for one that takes no round, and replaced. Measured
/// over the 1371 rounds this host ran until 2026-12-18: from the time one
/// was due and none ran to its start took 0 s at the median, 315 s at the
/// 95th percentile and 665 s at the 99th; four took past 30 min, all the
/// watch stuck.
pub const UNHEARD_BOUND_MS: i64 = 30 * 60 * 1000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Round {
    pub n: u64,
    pub episode: String,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake_at: Option<i64>,
    /// When it ended (ms): reported, or past its bound; `None`: it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_awake: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub round: u64,
    pub episode: String,
    pub text: String,
    /// What only the owner can do: spend money, mostly.
    pub human: Option<String>,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake_at: Option<i64>,
}

/// An owner-only finding whose round was reported: remembered by key until
/// its words (`what`, `fix`) change, so one that clears and comes back in
/// the same words starts no second round.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OwnerReported {
    pub what: String,
    pub fix: String,
    pub round: u64,
    pub ended: RoundEnd,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Watch {
    /// Its session, as it started; `None`: none is recorded.
    pub session: Option<Started>,
    pub episodes: BTreeMap<String, Episode>,
    /// The round running now.
    pub round: Option<Round>,
    /// The latest round that ended; `None`: none since this was kept.
    pub last_round: Option<Round>,
    pub rounds: u64,
    /// The latest reports, newest last.
    pub reports: Vec<Report>,
    pub last_look: i64,
    /// Admission held since then, for this reason.
    pub held: Option<(i64, String)>,
    /// Awake clock ms when admission became held; `None` for holds recorded before awake tracking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_awake: Option<i64>,
    /// The kind of `held`'s reason; none for one noted before kinds were kept.
    pub held_kind: Option<crate::start::Kind>,
    /// The report whose owner's part the owner has seen.
    pub seen: u64,
    /// Until when (ms) the owner has read the Decided records (`decided --read`).
    pub decided_read: i64,
    /// The terminals its sessions were started in, the latest `KEPT`: the
    /// only watch terminals this database's factorium calls its own.
    pub opened: Vec<String>,
    /// Terminals of its sessions whose close failed, with why: the backend
    /// refused, or lists them still.
    pub unclosed: Vec<(String, String)>,
    /// Since when it is not running, and why, as the looks found it; `None`:
    /// it runs, or no look has found otherwise.
    pub down: Option<Down>,
    /// Owner-only findings whose round was reported, keyed by finding key:
    /// remembered until their words change, so one that clears and comes back
    /// in the same words starts no second round.
    pub owner_reported: BTreeMap<String, OwnerReported>,
    /// An owner-only finding whose episode closed while its round was still
    /// running: `(key, what, fix)`, so its report still remembers it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_owner_round: Option<(String, String, String)>,
}

/// The watch not running: since the first look that found it so (ms), and
/// why, as the last look found it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Down {
    pub since: i64,
    pub why: String,
}

/// How long the watch is not running before the owner is told: twice the
/// up bound, so a restart of its session had its time to mend it.
pub const DOWN_TOLD_MS: i64 = 2 * crate::health::UP_BOUND_MS;

/// Whether the watch's session runs, as a look saw it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Running {
    /// Its harness is up in its terminal.
    Yes,
    /// It does not run: why.
    No(String),
    /// Not known: the backend gave no answer.
    #[default]
    Unknown,
}

/// How many reports the watch keeps in its state.
const KEPT: usize = 50;

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum WatchEvent {
    WatchStarted(Started),
    /// A look found it not running, for this reason (`at`, ms).
    WatchDown {
        why: String,
        at: i64,
    },
    /// A look found it running again.
    WatchUp,
    /// Written before the outbox (#47); read and ignored.
    BriefHanded,
    WatchEnded,
    /// Closing its session's terminal failed: why.
    WatchCloseFailed {
        terminal: String,
        why: String,
    },
    Looked {
        at: i64,
    },
    EpisodeOpened {
        #[serde(flatten)]
        found: Found,
        at: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        awake_at: Option<i64>,
    },
    /// What was said about an open episode, all of it.
    EpisodeHeard {
        key: String,
        heard: Vec<String>,
    },
    EpisodeClosed {
        key: String,
    },
    /// The finding of the episode whose round starts or runs says something
    /// else than when it was last kept.
    EpisodeSaid {
        key: String,
        what: String,
        fix: String,
    },
    /// An open episode's finding turned quiet, or loud ([`Found::quiet`]).
    EpisodeQuiet {
        key: String,
        quiet: bool,
    },
    RoundStarted {
        n: u64,
        episode: String,
        at: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        awake_at: Option<i64>,
    },
    RoundEnded {
        n: u64,
        why: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        awake_at: Option<i64>,
    },
    /// Written before the outbox (#47), which now records what reached
    /// each watch session; read and ignored.
    RoundSent {
        n: u64,
        terminal: String,
    },
    Reported(Report),
    AdmissionHeld {
        why: String,
        at: i64,
        /// None in one kept before kinds were.
        #[serde(default)]
        kind: Option<crate::start::Kind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        awake_at: Option<i64>,
    },
    AdmissionOpen,
    HumanSeen {
        round: u64,
    },
    /// The owner read every Decided record made until `at` (ms).
    DecidedRead {
        at: i64,
    },
}

/// The running round ended at `(at, awake_at)`: it is the last round now.
/// Answers its episode; `None`: none ran.
fn end_round(s: &mut Watch, at: i64, awake_at: Option<i64>) -> Option<String> {
    let r = s.round.take()?;
    let episode = r.episode.clone();
    s.last_round = Some(Round { ended: Some(at), ended_awake: awake_at, ..r });
    Some(episode)
}

/// `v` with `item` last, holding the last [`KEPT`] only.
fn kept<T>(v: &mut Vec<T>, item: T) {
    v.push(item);
    v.drain(..v.len().saturating_sub(KEPT));
}

pub struct Watches;

impl Aggregate for Watches {
    const NAME: &'static str = "watch";
    type State = Watch;
    type Event = WatchEvent;

    /// "3": its session is kept as it started, whole.
    fn code() -> &'static str {
        "3"
    }

    fn evolve(s: &mut Watch, event: WatchEvent) {
        match event {
            WatchEvent::WatchStarted(st) => {
                kept(&mut s.opened, st.terminal.clone());
                s.session = Some(st);
            }
            WatchEvent::BriefHanded | WatchEvent::RoundSent { .. } => {}
            WatchEvent::WatchEnded => s.session = None,
            WatchEvent::WatchCloseFailed { terminal, why } => {
                s.unclosed.retain(|(t, _)| *t != terminal);
                kept(&mut s.unclosed, (terminal, why));
            }
            WatchEvent::Looked { at } => s.last_look = at,
            WatchEvent::WatchDown { why, at } => {
                s.down = Some(Down { since: s.down.as_ref().map_or(at, |d| d.since), why })
            }
            WatchEvent::WatchUp => s.down = None,
            WatchEvent::EpisodeOpened { found, at, awake_at } => {
                let prev = s.reported_owner(&found).cloned();
                let Found { key, what, fix, heard, quiet, owner } = found;
                let mut e = Episode {
                    what,
                    fix,
                    opened_at: at,
                    opened_awake: awake_at,
                    heard,
                    quiet,
                    owner,
                    ..Episode::default()
                };
                if let Some(prev) = prev {
                    (e.round, e.rounds, e.ended) = (Some(prev.round), 1, Some(prev.ended));
                }
                s.episodes.insert(key, e);
            }
            WatchEvent::EpisodeHeard { key, heard } => {
                if let Some(e) = s.episodes.get_mut(&key) {
                    e.heard = heard;
                }
            }
            WatchEvent::EpisodeClosed { key } => {
                if let Some(e) = s.episodes.remove(&key).filter(|e| e.owner)
                    && s.round.as_ref().is_some_and(|r| r.episode == key)
                {
                    s.closed_owner_round = Some((key, e.what, e.fix));
                }
            }
            WatchEvent::EpisodeSaid { key, what, fix } => {
                if let Some(e) = s.episodes.get_mut(&key) {
                    (e.what, e.fix) = (what, fix);
                }
            }
            WatchEvent::EpisodeQuiet { key, quiet } => {
                if let Some(e) = s.episodes.get_mut(&key) {
                    e.quiet = quiet;
                }
            }
            WatchEvent::RoundStarted { n, episode, at, awake_at } => {
                if let Some(e) = s.episodes.get_mut(&episode) {
                    (e.round, e.rounds) = (Some(n), e.rounds + 1);
                }
                s.rounds = n;
                s.round = Some(Round { n, episode, at, awake_at, ended: None, ended_awake: None });
            }
            WatchEvent::RoundEnded { awake_at, .. } => {
                s.closed_owner_round = None;
                if let Some(episode) = end_round(s, s.last_look, awake_at)
                    && let Some(e) = s.episodes.get_mut(&episode)
                {
                    e.ended = Some(RoundEnd { at: s.last_look, awake_at, report: None });
                }
            }
            WatchEvent::AdmissionHeld { why, at, kind, awake_at } => {
                (s.held, s.held_kind, s.held_awake) = (Some((at, why)), kind, awake_at)
            }
            WatchEvent::AdmissionOpen => (s.held, s.held_kind, s.held_awake) = (None, None, None),
            WatchEvent::HumanSeen { round } => s.seen = round,
            WatchEvent::DecidedRead { at } => s.decided_read = at,
            WatchEvent::Reported(r) => {
                end_round(s, r.at, r.awake_at);
                let closed = s.closed_owner_round.take().filter(|(k, _, _)| *k == r.episode);
                let ended = RoundEnd { at: r.at, awake_at: r.awake_at, report: Some(r.text.clone()) };
                let owner_words = match s.episodes.get_mut(&r.episode) {
                    Some(e) => {
                        if e.round.is_none() {
                            (e.round, e.rounds) = (Some(r.round), 1);
                        }
                        e.ended = Some(ended.clone());
                        e.owner.then(|| (e.what.clone(), e.fix.clone()))
                    }
                    None => closed.map(|(_, what, fix)| (what, fix)),
                };
                if let Some((what, fix)) = owner_words {
                    s.owner_reported.insert(r.episode.clone(), OwnerReported { what, fix, round: r.round, ended });
                }
                kept(&mut s.reports, r);
            }
        }
    }
}

/// The watch's session as it started: the command's params, the event and the
/// watch's own record of it alike; kept outside the store too, where the
/// daemon reaches it when the store cannot be read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Started {
    pub terminal: String,
    pub harness: String,
    pub account: Option<String>,
    /// Where its session keeps its files, as `Harness::home` decided it at
    /// its start; `None`: started before the home was recorded.
    pub home: Option<String>,
    /// The hash of the rules its brief was written from: a binary whose
    /// rules hash otherwise restarts it between rounds.
    pub rules: Option<String>,
    /// The backend CLI that opened its terminal (ADR 0070).
    #[serde(default)]
    pub backend: Option<String>,
    /// When it started (ms), as the command records it; 0: before starts were timed.
    #[serde(default)]
    pub at: i64,
    /// Awake clock ms when it started; `None` for sessions started before awake tracking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake_at: Option<i64>,
}

command!(StartWatch, "watch.start", Watches, Started, |_p| watch_id(), |s, p, now| {
    Ok(vec![WatchEvent::WatchStarted(Started { at: now.0, ..p.clone() })])
});

// The watch's session was closed: the next look starts a fresh one.
// Params: why its terminal is not closed; `None`: the backend no longer lists it.
command!(EndWatch, "watch.end", Watches, Option<String>, |_p| watch_id(), |s, p, _now| {
    let Some(Started { terminal, .. }) = &s.session else { return Ok(Vec::new()) };
    let mut events = vec![WatchEvent::WatchEnded];
    if let Some(why) = p {
        events.push(WatchEvent::WatchCloseFailed { terminal: terminal.clone(), why: why.clone() });
    }
    Ok(events)
});

/// One finding, as a look hands it on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Found {
    pub key: String,
    pub what: String,
    pub fix: String,
    /// What was said about it: comments on a waiting worker's issue.
    #[serde(default)]
    pub heard: Vec<String>,
    /// A doctor line the watch has nothing to do for: its episode starts no round.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// Only the owner can mend it, as its fix says: it starts one round,
    /// which tells him, and none again while its words stay the same — even
    /// if it clears and comes back — until its words change; doctor shows it
    /// unresolved while it stands.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub owner: bool,
}

impl Found {
    /// A finding the watch starts rounds for, nothing said of it yet.
    pub fn new(key: String, what: String, fix: impl Into<String>) -> Found {
        Found { key, what, fix: fix.into(), heard: Vec::new(), quiet: false, owner: false }
    }

    /// A quiet finding: shown by doctor, starts no watch round.
    pub fn quiet(key: String, what: String, fix: impl Into<String>) -> Found {
        Found { quiet: true, ..Found::new(key, what, fix) }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Look {
    pub found: Vec<Found>,
    /// The round bound, ms.
    pub bound: i64,
    /// An episode still standing this long (ms) after its round ended is due another.
    #[serde(default)]
    pub again: i64,
    /// Rounds an episode starts at most.
    #[serde(default)]
    pub rounds_max: u32,
    /// Whether the watch's session can take a round now: it runs, and its
    /// turn is closed. A line typed before it is up goes to the shell.
    pub ready: bool,
    /// Whether its session runs at all.
    #[serde(default)]
    pub running: Running,
    /// Awake clock ms at this look; `None` falls back to wall-clock `now`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake: Option<i64>,
}

// A look: the watch not running is noted since the look that first found it
// so, and running again, cleared; episodes open for new findings and close for gone ones, and an
// open one turns quiet or loud as its finding does (loud, it is due its round
// at the next look); a round
// past its bound ends; and, with none running, the oldest episode due a
// round starts one, once the watch's session can take it: one never
// rounded first, then one still standing `again` after its round ended.
// A quiet one starts none. The episode whose round starts or runs says its
// finding as it is now.
command!(LookNow, "watch.look", Watches, Look, |_p| watch_id(), |s, p, now| {
    let mut ev = vec![WatchEvent::Looked { at: now.0 }];
    match (&p.running, &s.down) {
        (Running::No(why), d) if d.as_ref().is_none_or(|d| d.why != *why) => {
            ev.push(WatchEvent::WatchDown { why: why.clone(), at: now.0 })
        }
        (Running::Yes, Some(_)) => ev.push(WatchEvent::WatchUp),
        _ => {}
    }
    for f in &p.found {
        match s.episodes.get(&f.key) {
            None => ev.push(WatchEvent::EpisodeOpened { found: f.clone(), at: now.0, awake_at: p.awake }),
            Some(e) => {
                if e.heard != f.heard {
                    ev.push(WatchEvent::EpisodeHeard { key: f.key.clone(), heard: f.heard.clone() });
                }
                if e.quiet != f.quiet {
                    ev.push(WatchEvent::EpisodeQuiet { key: f.key.clone(), quiet: f.quiet });
                }
            }
        }
    }
    let gone: Vec<&String> = s.episodes.keys().filter(|k| !p.found.iter().any(|f| &f.key == *k)).collect();
    for k in &gone {
        ev.push(WatchEvent::EpisodeClosed { key: (*k).clone() });
    }
    let timed_out = s.round.as_ref().filter(|r| crate::when::awake_elapsed(r.at, r.awake_at, now.0, p.awake) > p.bound);
    if let Some(r) = timed_out {
        ev.push(WatchEvent::RoundEnded { n: r.n, why: "past its bound".into(), awake_at: p.awake });
    }
    let mut rounded = s.round.as_ref().filter(|_| timed_out.is_none()).map(|r| r.episode.clone());
    if rounded.is_none() && p.ready {
        let ended = timed_out.map(|r| &r.episode);
        let next = (s.episodes.iter())
            .filter(|(k, e)| e.due(now.0, p.awake, p.again, p.rounds_max) && !gone.contains(k) && ended != Some(*k))
            .min_by_key(|(_, e)| (e.round.is_some(), e.ended.as_ref().map_or(e.opened_at, |d| d.at)))
            .map(|(k, _)| k.clone())
            .or_else(|| {
                p.found
                    .iter()
                    .find(|f| !f.quiet && !s.episodes.contains_key(&f.key) && s.reported_owner(f).is_none())
                    .map(|f| f.key.clone())
            });
        if let Some(episode) = &next {
            ev.push(WatchEvent::RoundStarted {
                n: s.rounds + 1,
                episode: episode.clone(),
                at: now.0,
                awake_at: p.awake,
            });
        }
        rounded = next;
    }
    // Kept for the round's episode alone: many a finding counts minutes, and says another at each look.
    if let Some(key) = rounded
        && let (Some(e), Some(f)) = (s.episodes.get(&key), p.found.iter().find(|f| f.key == key))
        && (&e.what, &e.fix) != (&f.what, &f.fix)
    {
        ev.push(WatchEvent::EpisodeSaid { key, what: f.what.clone(), fix: f.fix.clone() });
    }
    Ok(ev)
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Filed {
    pub text: String,
    pub human: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake: Option<i64>,
}

command!(FileReport, "watch.report", Watches, Filed, |_p| watch_id(), |s, p, now| {
    let Some(r) = &s.round else { return no("no_round", "no round is running") };
    if p.text.trim().is_empty() {
        return no("no_text", "a report says what was found and done");
    }
    Ok(vec![WatchEvent::Reported(Report {
        round: r.n,
        episode: r.episode.clone(),
        text: p.text.clone(),
        human: p.human.clone().filter(|h| !h.trim().is_empty()),
        at: now.0,
        awake_at: p.awake,
    })])
});

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Admission {
    pub reason: Option<crate::start::Reason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awake: Option<i64>,
}

// Admission's state: held for one kind of reason stays held since it began; `None`: nothing holds it.
command!(NoteAdmission, "watch.admission", Watches, Admission, |_p| watch_id(), |s, p, now| {
    Ok(match (&p.reason, &s.held) {
        (Some(w), Some(_)) if Some(w.kind) == s.held_kind => Vec::new(),
        (Some(w), _) => {
            vec![WatchEvent::AdmissionHeld { why: w.why.clone(), at: now.0, kind: Some(w.kind), awake_at: p.awake }]
        }
        (None, Some(_)) => vec![WatchEvent::AdmissionOpen],
        (None, None) => Vec::new(),
    })
});

command!(SeeHuman, "watch.seen", Watches, u64, |_p| watch_id(), |s, p, now| {
    crate::only(*p > s.seen, WatchEvent::HumanSeen { round: *p })
});

// The owner reads every Decided record made until now.
command!(MarkDecidedRead, "watch.decided_read", Watches, (), |_p| watch_id(), |_s, _p, now| Ok(vec![
    WatchEvent::DecidedRead { at: now.0 }
]));

/// How long an outage goes on before the watch is briefed of it again, ms.
const OUTAGE_REPEAT: i64 = crate::when::HOUR;

/// Looks failing in a row on the same store error, kept outside the store:
/// one episode per error, one brief at its start and one each hour while it lasts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Outage {
    pub error: String,
    /// When the first of them failed, ms.
    pub since: i64,
    pub failures: u64,
    /// When the watch was last briefed of it; `None`: not yet.
    pub briefed: Option<i64>,
}

impl Outage {
    /// The outage once one more look failed on `error` at `now`: the same
    /// error goes on, another starts its own episode.
    pub fn failed(before: Option<Outage>, error: &str, now: i64) -> Outage {
        match before {
            Some(o) if o.error == error => Outage { failures: o.failures + 1, ..o },
            _ => Outage { error: error.into(), since: now, failures: 1, briefed: None },
        }
    }

    /// Whether the watch is to be briefed of it at `now`.
    pub fn due(&self, now: i64) -> bool {
        self.briefed.is_none_or(|at| now - at >= OUTAGE_REPEAT)
    }

    /// The brief typed at the watch's session: `version` the daemon's, `data` its data directory,
    /// `service` launchd's target for the installed service (`user/<uid>/...` or `gui/<uid>/...`).
    pub fn brief(&self, version: &str, data: &str, service: &str) -> String {
        format!(
            "factorium (the daemon, outside its store): every look has failed since {} ({} so far): {} — \
             factorium {version} cannot read its store, so no episode, round or `factorium` command works now. \
             Without them: read {data}/daemon.log, the data directory {data}, and Homebrew's factorium \
             (`brew list --versions factorium`: the versions it keeps; `brew info factorium`). The service runs \
             what Homebrew links, once restarted (`launchctl kickstart -k {service}`). Tell the owner what you found. \
             This comes again each hour while it lasts.",
            crate::when::utc(self.since),
            self.failures,
            self.error
        )
    }

    /// Doctor's one finding when it cannot read the store at all.
    pub fn finding(error: &str, data: &str) -> Found {
        Found::new(
            "store".into(),
            format!("factorium cannot read its store in {data}: {error}"),
            format!(
                "a binary and a database that do not match: see which factorium runs (`brew list --versions \
                 factorium`) and {data}/daemon.log; link a version that reads this store, or migrate the store"
            ),
        )
    }
}
