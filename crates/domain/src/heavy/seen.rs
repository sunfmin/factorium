//! The heavy queue as doctor reads it, and its findings: an urgent issue's
//! halt, and each named resource whose holding stands wrong.

use factum_core::Uuid;

use super::{GivenBack, HOST, PROBES_BEFORE_REPAIR, Queue, Repair};
use crate::settings::{Settings, Time};
use crate::watch::Found;
use crate::when::minutes;

/// How long a resource given back because its holder died stays a finding, ms.
pub const GIVEN_BACK_SHOWN: i64 = crate::when::HOUR;

/// The queue, and what the host and the workers say of its holders.
pub struct Seen<'a> {
    pub queue: &'a Queue,
    /// The running entries holding a named resource whose holder is gone,
    /// and why: a command's waiter died, or its worker ended.
    pub holders_gone: Vec<(Uuid, String)>,
    /// The workers of the queue's give-backs that have ended: none of them
    /// will run on the resource again.
    pub given_back_ended: Vec<Uuid>,
}

impl Seen<'_> {
    /// The urgent issues' halt, while one stands: nothing to fix, said so.
    pub fn halt(&self, f: &mut Vec<Found>) {
        let halt = &self.queue.halt;
        if halt.is_empty() {
            return;
        }
        let by = halt.join(", ");
        f.push(Found::new(
            format!("halt:{by}"),
            format!(
                "urgent {by} goes first: its heavy commands start ahead of those not urgent, and one not urgent \
                 that runs is cut short only while an urgent one waits with no room for it; with none waiting the \
                 rest start by the ordinary order and room; workers start as admission allows, and landings, \
                 promotions and cuts go on, behind the urgent issue's heavy commands"
            ),
            "nothing to do while it works: once it lands, or is closed or `issue edit --no-urgent`, the next tick \
             lifts it",
        ));
    }

    /// A named resource whose holder is gone, whose worker ended, or that it
    /// holds past the time it declared; one down that is wanted back
    /// ([`Queue::wanted`]: an entry asks for it, or it is down past `down_bound`) or held; one factorium gave back, for
    /// an hour, while its worker lives and has not asked for it again (the queue
    /// keeps a give-back only until then).
    pub fn resources(&self, s: &Settings, now: i64, awake: i64, f: &mut Vec<Found>) {
        let q = self.queue;
        let unqueue = "read its worker's terminal and issue; if it no longer holds it for anyone, take it off with \
                       `factorium unqueue <entry>`: the resource goes to the next waiting for it";
        let all = q.resources(now, s.order(), &s.resources);
        for e in q.running() {
            let named: Vec<&str> = e.asks().into_iter().filter(|r| *r != HOST).collect();
            if named.is_empty() {
                continue;
            }
            let worker = e.ask.asker.worker().map_or(String::new(), |w| format!(", worker {w}"));
            let by = format!("`{}` (entry {}{worker})", e.ask.what, e.ask.id);
            let waiting: usize = all.iter().filter(|r| named.contains(&r.name.as_str())).map(|r| r.waiting.len()).sum();
            let why = if let Some((_, gone)) = self.holders_gone.iter().find(|(id, _)| *id == e.ask.id) {
                Some(format!("and {gone}; the next tick ends what it ran, if it still runs, and gives it back"))
            } else if let (Some(started), Some(hold_for)) = (e.started_at, e.ask.asker.hold_for()) {
                let held = crate::when::awake_since(started, e.started_awake, now, awake);
                (held > hold_for).then(|| format!("past the time it declared, by {} min", minutes(held - hold_for)))
            } else {
                None
            };
            if let Some(why) = why {
                f.push(Found::new(
                    format!("resource:{}", e.ask.id),
                    format!("{} held by {by}, {why}; {waiting} waiting for it", named.join(" and ")),
                    unqueue,
                ));
            }
        }
        let bound = s.ms(Time::DownBound);
        for (name, d) in &q.down {
            let (waiting, held) = (q.asking(name, now).count(), q.holders(name).next().is_some());
            if !held && !q.wanted(name, d, now, bound) {
                continue;
            }
            let declared = s.resources.get(name);
            let probe = declared.and_then(|r| r.probe.as_deref()).unwrap_or_default();
            let repair = match (&d.repair, declared.and_then(|r| r.repair.as_deref())) {
                (None, None) => "it declares no repair".to_string(),
                (None, Some(_)) if !d.repair_due() => {
                    format!("its repair waits for {PROBES_BEFORE_REPAIR} failed probes in a row, {} so far", d.failed)
                }
                (None, Some(_)) if !held => "its repair starts at the next tick".to_string(),
                (None, Some(_)) => format!("its repair waits, as {} holds it and may be using it", q.held_by(name)),
                (Some(Repair { at, ended: None }), _) => format!("its repair runs, for {} min", minutes(now - at)),
                (Some(Repair { at, ended: Some((ok, said)) }), _) => {
                    let how = if *ok { "exited 0".to_string() } else { format!("failed, {said}") };
                    format!("its repair ran {} min ago and {how}, and it is still down", minutes(now - at))
                }
            };
            f.push(Found::new(
                format!("resource:{name}:down"),
                format!(
                    "{name} is down since {} ({} min): its probe `{probe}` failed, {}; {repair}; {waiting} waiting for it",
                    crate::when::utc(d.since),
                    minutes(now - d.since),
                    d.why
                ),
                "nothing that asks for it starts until a tick's probe finds it up. While its repair runs, or waits for \
                 failed probes, wait for it: each tick probes it once. Held: the next tick after its holder ends \
                 repairs it if an entry waits for it or it is down past `down_bound`, or take the holder off (`factorium unqueue <entry>`). Repaired and still down, or no repair: bring it back by hand (its repair: `factorium \
                 settings --resource <name>` shows it), read why it died, and tell the owner",
            ));
        }
        let ended = |g: &&GivenBack| g.worker.is_some_and(|w| self.given_back_ended.contains(&w));
        for g in q.given_back.iter().filter(|g| now - g.at <= GIVEN_BACK_SHOWN && !ended(g)) {
            let worker = g.worker.map_or(String::new(), |w| format!(" of worker {w}"));
            f.push(Found::new(
                format!("resource:{}:{}", g.entry, g.resource),
                format!(
                    "{} was given back {} min ago: its holder `{}` (entry {}){worker} held it, and {}",
                    g.resource,
                    minutes(now - g.at),
                    g.what,
                    g.entry,
                    g.why
                ),
                "read the worker's terminal and issue: what it ran on the resource may have ended unfinished; whoever \
                 needs it runs it again",
            ));
        }
    }
}
