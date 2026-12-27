//! One pass over listed lines for doctor. Each line judges its own work
//! and uses the same mutants wait for its stall and the operator's view.

use std::collections::BTreeMap;

use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::{Daemon, Daemons, daemon_id};
use factorium_domain::daemon::{GateLack, lacks_named};
use factorium_domain::heavy::Queue;
use factorium_domain::idle::{Idle, Idles, Run, idle_id};
use factorium_domain::issue::{self, IssueRef, Status};
use factorium_domain::line::{self, Line, Lines, Stalls};
use factorium_domain::settings::{Settings, Time};
use factorium_domain::stack::{Stack, Stacks, stack_id};
use factorium_domain::watch::Found;
use factorium_domain::{declared, line_id, mutants, tracker, when, worker};
use factorium_host::{Git, Lag};
use factum::Uuid;
use serde_json::{Value, json};

use crate::{Answer, App};

/// The checkout's local base, where it cannot follow origin's as last fetched.
fn stuck_base(c: &Checkout, git: &Git) -> Option<Found> {
    let (behind, why) = match git.lag(&c.base, &c.fetched_base()).ok()? {
        Lag::Diverged { behind, ours } => (behind, format!("it has {ours} commits of its own")),
        Lag::Dirty { behind } => (behind, "it is checked out over changes not committed".into()),
        Lag::Even | Lag::Behind(_) => return None,
    };
    let (checkout, base, path) = (&c.name, &c.base, &c.path);
    Some(Found::new(
        format!("base:{checkout}"),
        format!("{checkout}: local {base} in {path} is {behind} commits behind origin/{base}, and {why}"),
        "commit or put aside the changes, or merge or rebase its own commits onto origin's; the next tick \
         fast-forwards it. factorium never resets it",
    ))
}

/// Where the landing of `worker` (as doctor names it) is in its checkout's stack, if it is:
/// its depth, what it merged onto, its merge, and its gate's state, as the queue holds it, or
/// what its host `lacks` that it waits for.
fn stacked(stack: &Stack, worker: Uuid, queue: &Queue, lacks: &[GateLack]) -> Value {
    let Some(at) = stack.layers.iter().position(|l| l.worker == worker) else { return Value::Null };
    let layer = &stack.layers[at];
    let entry = queue.entries.iter().find(|e| e.ask.asker.lands() && e.ask.asker.of() == Some(layer.worker));
    let gate = match (&layer.green, &layer.red, entry) {
        (Some(_), _, _) if at == 0 => "green".to_string(),
        (Some(_), _, _) => "green, waits for the gates below it".into(),
        (_, Some(_), _) => "red, told once the gates below it are green".into(),
        (None, None, Some(e)) if e.started_at.is_some() => "its gate runs".into(),
        (None, None, Some(e)) if let Some(to) = queue.swap_for(e) => {
            format!("its gate waits for the daemon's swap to factorium {to}")
        }
        (None, None, Some(e)) if let Some(r) = queue.full_for(e) => format!("its gate waits for {r}"),
        (None, None, None) if !lacks.is_empty() => {
            format!("its gate waits for what this host lacks: {}", lacks_named(lacks))
        }
        (None, None, Some(_)) => "its gate waits its turn in the heavy queue".into(),
        (None, None, None) => "its gate waits to be asked for: the heavy queue holds no entry of it".into(),
    };
    json!({ "depth": at + 1, "on": layer.on, "merge": layer.merged, "gate": gate })
}

/// Finding for a gate that ended without a verdict past its retry bound.
fn gate_ended_found(key: String, what: String, ended: &line::GateEnded, next: &str) -> Found {
    Found::new(
        key,
        format!("{what} ended without a verdict {} times: {}", ended.ends.len(), ended.summary()),
        format!(
            "no gate run finished, so this is not a red of the commit; inspect why the runs ended \
             (the backend, the host's memory guard, `hold_bound`, or an unqueue), fix that, and {next}"
        ),
    )
}

/// The line's last failures, until cleared, retried or disabled here.
fn failures(c: &Checkout, git: &Git, line: &Line, work: &Idle, (s, now): (&Settings, i64), f: &mut Vec<Found>) {
    let checkout = &c.name;
    f.extend(line.unlisted.as_ref().map(|u| mutants::unlisted(checkout, u)));
    if let Some((tip, why)) = &line.red
        && !super::fetch::red_reached(c, git, tip)
    {
        f.push(Found::new(
            format!("promotion:{checkout}:{tip}"),
            format!("{checkout}: the slow gate is red on proving tip {tip}: {why}"),
            "find the landing that broke it; open an issue to fix it, or hold landings with `factorium hold`",
        ));
    }
    if let Some(ended) = line.promotion_ended()
        && !super::fetch::red_reached(c, git, &ended.tip)
    {
        f.push(gate_ended_found(
            format!("promotion-ended:{checkout}:{}", ended.tip),
            format!("{checkout}: the slow gate on proving tip {}", ended.tip),
            ended,
            &format!("run `factorium promote {checkout}`"),
        ));
    }
    let lasting = line.refused.iter().filter(|(_, r)| r.lasts(now, s.ms(Time::StallBound)));
    f.extend(lasting.map(|(pusher, r)| r.found(checkout, *pusher)));
    if let Some(Run { tip, tail, .. }) = work.red().filter(|_| !c.idle_off) {
        f.push(Found::new(
            format!("idle:{checkout}:{tip}"),
            format!("{checkout}: its idle work is red on base tip {tip}: {tail}"),
            "find what on the base broke it; open an issue to fix it. The next idle run, once `every` has \
             passed, tries again",
        ));
    }
    // Held for an issue a person moves, it is doctor's `cuts_held`, not a round of the watch's.
    let failed = line.cut_failed.as_ref().filter(|_| line.cuts_held.is_none());
    if let (Some(line::CutFailure { version, why, .. }), Some(n)) = (failed, &line.no_room) {
        // Tried again until it is made: the repo has nothing to mend, unless it lasts.
        let bound = s.ms(Time::CutRoomBound);
        if now - n.since > bound {
            f.push(Found::new(
                format!("cut:{checkout}:{version}"),
                format!("{checkout}: cutting {version}: {}, past `cut_room_bound`: {why}", n.said()),
                "read what its last try says of the release host, and whether other checkouts' cuts get room there; it \
                 is tried every hour on, and this clears once it is made. If the host will have none, an issue moves \
                 the release elsewhere",
            ));
        }
    } else if let Some(c @ line::CutFailure { version, why, .. }) = failed
        && line.cut_retry_at(s.ms(Time::CutRetry)).is_none()
    {
        let first = c.earlier.as_ref().map_or(String::new(), |e| format!(" twice: first: {e}; then"));
        f.push(Found::new(
            format!("cut:{checkout}:{version}"),
            format!("{checkout}: cutting {version} failed{first}: {why}"),
            format!(
                "fix the step that failed (an issue if it is the repo's); each tick reads it back and clears this once \
                 it holds; the next promotion of a newer commit owes the cut again, or a cut by hand tries it now. If \
                 only a person can mend it (a certificate, a licence this host lacks), leave it to them on an issue \
                 (`issue wait-for-human`) and hold the cuts for it: `factorium hold {checkout} --cuts --by <issue> \
                 --why <what it waits for>`: no cut then starts by itself, and this finding clears, until that issue is \
                 readied or closed"
            ),
        ));
    }
    let bound = s.ms(Time::FormulaBound);
    if let Some(left) = line.left.as_ref().filter(|l| now - l.since > bound) {
        f.push(Found::new(
            format!("cut:{checkout}:{}", left.version),
            format!("{checkout}: past the formula bound of {} min, {}", when::minutes(bound), left.said()),
            "read how the release that tagged it ended, on the host that cut it: run it again on that tag, or, if it \
             is given up, delete the tag from origin, and the next tick cuts the version here; once Homebrew has the \
             formula, a tick installs it and this clears",
        ));
    }
}

impl App {
    /// In checkout order, then stalls in queue, landing and move order.
    pub(crate) async fn line_findings(
        &self,
        checkouts: &[Checkout],
        queue: &Queue,
        s: &Settings,
        f: &mut Vec<Found>,
        view: Option<&mut Value>,
    ) -> Answer<Vec<Found>> {
        let (now, awake) = (self.now(), self.awake());
        // As the daemon's last good tick recorded it: doctor's process drains nothing.
        let Daemon { held, gate_lacks, .. } = self.state::<Daemons>(daemon_id()).await?;
        let lacks = |checkout: &str| gate_lacks.get(checkout).map_or(&[][..], Vec::as_slice);
        let stalls = Stalls { queue, settings: s, now, awake, swap: held.as_ref() };
        let mut moves = Vec::new();
        let mut lines = BTreeMap::new();
        let (mut idle, mut promoted, mut holds, mut mutants, mut moving, mut cuts_held, mut cuts_waiting) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for c in checkouts {
            let checkout = &c.name;
            let line = self.state::<Lines>(line_id(checkout)).await?;
            let stack = self.state::<Stacks>(stack_id(checkout)).await?;
            // What the base declares, as last fetched: doctor fetches nothing.
            let git = self.host.git(&c.path);
            let declared = crate::declared_at(&git, &c.fetched_base());
            let cuts = declared.as_ref().is_ok_and(|d| d.cut.is_some());
            let tasks = declared.as_ref().ok().and_then(|d| d.idle.as_ref());
            let late = tasks.filter(|i| i.tasks.is_some() && !c.idle_off).map(|i| self.late(i, s));
            if let Ok(d) = declared {
                f.extend(declared::fit_findings(checkout, &self.fits(&git, &c.fetched_base(), &d)));
            }
            f.extend(stuck_base(c, &git));
            let work = self.state::<Idles>(idle_id(checkout)).await?;
            failures(c, &git, &line, &work, (s, now), f);
            // Doctor reports the open issue's time window. Only a promotion
            // asks stablehand whether it can start a worker in that window.
            let wait = match &line.awaited {
                Some(a) if self.issue(checkout, a.number).await?.status != Status::Closed => {
                    mutants::waits(a, true, now, s.ms(Time::MutantsBound)).map(|until| (a.number, until))
                }
                _ => None,
            };
            let flight = super::in_flight(&self.data(), checkout);
            // A need of its gate the host lacks holds its promotion and its landings: that is
            // its own finding, not a stall.
            let waits = wait.is_some() || !lacks(checkout).is_empty();
            stalls.moves(checkout, &line, cuts, waits, &flight, &mut moves);
            if view.is_some() {
                let overdue = late.and_then(|late| work.overdue(checkout, &late, queue, now));
                idle.push(json!({ "checkout": checkout, "last": work.last, "overdue": overdue }));
                if let Some(why) = &line.held {
                    holds.push((checkout, why.clone()));
                }
                if let Some(h) = &line.cuts_held {
                    let utc = when::utc(h.since);
                    cuts_held
                        .push(json!({ "checkout": checkout, "on": h.on, "why": h.why, "since": h.since, "utc": utc }));
                }
                if let (Some(cut), Some(n), None) = (&line.cut_failed, &line.no_room, &line.cuts_held) {
                    let next = line.cut_retry_at(s.ms(Time::CutRetry));
                    cuts_waiting.push(json!({
                        "checkout": checkout, "version": cut.version, "why": cut.why, "tries": n.tries,
                        "since": n.since, "utc": when::utc(n.since), "next": next, "next_utc": next.map(when::utc),
                    }));
                }
                if line.promoted.is_some() {
                    promoted.push(json!({ "checkout": checkout, "tip": line.promoted, "gated": line.gated }));
                }
                if let Some((number, until)) = wait {
                    let (issue, utc) = (format!("{checkout}#{number}"), when::utc(until));
                    mutants.push(json!({ "checkout": checkout, "issue": issue, "until": until, "utc": utc, "left_s": (until - now) / 1000 }));
                }
                for m in flight {
                    let (since, utc) = (m.since, when::utc(m.since));
                    moving.push(json!({ "checkout": checkout, "move": m.mv, "phase": m.phase, "since": since, "utc": utc, "holder": m.holder }));
                }
            }
            lines.insert(checkout, (line, stack));
        }

        let mut asks = Vec::new();
        for w in self.rows(tracker::workers(Some(worker::Status::Landing), false)).await? {
            let urgent = self.issue(&w.checkout, w.number).await?.urgent;
            asks.push((w, urgent));
        }
        issue::urgent_first(&mut asks, |(_, urgent)| *urgent);
        let mut found: Vec<_> = stalls.queue().into_iter().collect();
        let mut landing = Vec::new();
        for (w, urgent) in &asks {
            let issue = IssueRef::new(&w.checkout, w.number);
            let current = lines.get(&w.checkout);
            let line = current.map(|(line, _)| line);
            let stack_ref = current.map(|(_, stack)| stack);
            let moved = stack_ref.and_then(|stack| stack.moved);
            let lacks = lacks(&w.checkout);
            let head = checkouts
                .iter()
                .find(|c| c.name == w.checkout)
                .and_then(|c| self.host.git(&c.path).sha(&w.branch).ok());
            let gate_ended = stack_ref.and_then(|s| s.gate_ended(w.worker, head.as_deref()));
            if let Some(ended) = gate_ended {
                f.push(gate_ended_found(
                    format!("landing-ended:{}:{}", w.worker, ended.tip),
                    format!("{issue}: its fast gate on {}", ended.tip),
                    ended,
                    "retry the landing",
                ));
            } else if lacks.is_empty() {
                found.extend(stalls.landing(&w.worker.to_string(), &issue, w.state.since, line, moved));
            }
            if view.is_some() {
                let same = asks.iter().filter(|(o, _)| o.checkout == w.checkout);
                let place = same.clone().position(|(o, _)| o.worker == w.worker).map_or(0, |i| i + 1);
                let stack = match current {
                    Some((_, stack)) => stacked(stack, w.worker, queue, lacks),
                    None => stacked(&self.state::<Stacks>(stack_id(&w.checkout)).await?, w.worker, queue, lacks),
                };
                let mut row = json!({ "worker": w.worker, "issue": issue, "place": place, "of": same.count(), "urgent": urgent, "stack": stack });
                if let Some(swap) = stalls.holds_landings().filter(|_| row["stack"].is_null()) {
                    row["held"] = json!(swap.draining(now, awake));
                }
                landing.push(row);
            }
        }
        if let Some(v) = view {
            v["idle"] = Value::Array(idle);
            v["promoted"] = Value::Array(promoted);
            v["holds"] = json!(holds);
            v["cuts_held"] = Value::Array(cuts_held);
            v["cuts_waiting"] = Value::Array(cuts_waiting);
            v["mutants"] = Value::Array(mutants);
            v["moving"] = Value::Array(moving);
            v["landing"] = Value::Array(landing);
        }
        found.extend(moves);
        Ok(found)
    }
}
