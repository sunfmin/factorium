//! Doctor: what it reads from the database and the host, for the owner's
//! `doctor` and the watch's look alike, and the owner's view it answers.

use factorium_domain::idle::{Idles, idle_id};
use factorium_domain::issue::{self, Author, Status};
use factorium_domain::issue::{Filed, IssueRef};
use factorium_domain::kit::{Kits, kit_id};
use factorium_domain::line::Lines;
use factorium_domain::line_id;
use factorium_domain::stack::{Stacks, stack_id};
use factorium_domain::tracker;
use factorium_domain::{admission, daemon, decided, doctor, heavy, watch, worker};
use factum::Value;
use serde_json::json;

use crate::issues::Found;
use crate::{Answer, App, Refusal};

impl App {
    /// Where the landing of `worker` (as doctor names it) is in `checkout`'s stack, if it is:
    /// its depth, what it merged onto, its merge, and its gate's state, as the queue holds it.
    async fn stacked(&self, checkout: &str, worker: &str, queue: &heavy::Queue) -> Answer<Value> {
        let stack = self.state::<Stacks>(stack_id(checkout)).await?;
        let Some(at) = stack.layers.iter().position(|l| l.worker.to_string() == worker) else { return Ok(Value::Null) };
        let layer = &stack.layers[at];
        let entry = queue.entries.iter().find(|e| e.ask.lands == Some(layer.worker));
        let gate = match (&layer.green, &layer.red, entry) {
            (Some(_), _, _) if at == 0 => "green".to_string(),
            (Some(_), _, _) => "green, waits for the gates below it".into(),
            (_, Some(_), _) => "red, told once the gates below it are green".into(),
            (None, None, Some(e)) if e.started_at.is_some() => "its gate runs".into(),
            (None, None, Some(e)) if let Some(r) = queue.full_for(e) => format!("its gate waits for {r}"),
            (None, None, _) => "its gate waits its turn in the heavy queue".into(),
        };
        Ok(json!({ "depth": at + 1, "on": layer.on, "merge": layer.merged, "gate": gate }))
    }

    /// What doctor reads, from the database and a reading.
    pub(crate) async fn seen(&self) -> Answer<doctor::Seen> {
        let mut seen = doctor::Seen::default();
        for w in self.rows(tracker::workers(Some(worker::Status::Waiting), false)).await? {
            let issue = format!("{}#{}", w.checkout, w.number);
            let wk = self.state::<worker::Workers>(w.worker).await?;
            let on = self.issue(&w.checkout, w.number).await?;
            let heard = on.heard_since(w.state.since).map(|n| n.text.clone()).collect();
            let why = w.state.why.unwrap_or_default();
            let mut parked = Vec::new();
            if wk.parked {
                let waits = self.blockers(&on).await?.into_iter().filter(|w| w.met.is_none());
                parked = waits.map(|w| doctor::Unmet { on: w.on, why: w.why }).collect();
            }
            let limited = wk.waits_on_limit().map(|l| l.until);
            let worker = w.worker.to_string();
            seen.waiting.push(doctor::WaitingSeen { worker, issue, why, heard, parked, limited });
        }
        for w in self.rows(tracker::workers(Some(worker::Status::Landing), false)).await? {
            let (worker, since) = (w.worker.to_string(), w.state.since);
            let urgent = self.issue(&w.checkout, w.number).await?.urgent;
            seen.landing.push(doctor::LandingSeen { worker, checkout: w.checkout, number: w.number, since, urgent });
        }
        // In the order they land: the urgent first, as the line takes them.
        factorium_domain::issue::urgent_first(&mut seen.landing, |l| l.urgent);
        for c in self.rows(tracker::listed()).await? {
            let line = self.state::<Lines>(line_id(&c.name)).await?;
            // What the base declares, as last fetched: doctor fetches nothing.
            let git = self.host.git(&c.path);
            let declared = crate::declared_at(&git, &c.fetched_base());
            let cuts = declared.as_ref().is_ok_and(|d| d.cut.is_some());
            let fits = declared.map(|d| self.fits(&git, &c.fetched_base(), &d)).unwrap_or_default();
            let stuck = crate::line::stuck_base(&c, &git);
            let idle = self.state::<Idles>(idle_id(&c.name)).await?;
            let idle_off = c.idle_off;
            let mutants = match line.awaited {
                Some(f) if self.issue(&c.name, f.number).await?.status != issue::Status::Closed => {
                    Some((f.number, f.at + self.settings().await?.ms(factorium_domain::settings::Time::MutantsBound)))
                }
                _ => None,
            };
            seen.lines.push(doctor::LineSeen { checkout: c.name, line, cuts, stuck, idle, idle_off, mutants, fits });
        }
        seen.ready = self.ready_seen().await?;
        seen.stablehand = self.stablehand_seen().await?;
        seen.unmoved = self.unmoved(&self.state::<Kits>(kit_id()).await?);
        seen.queue = self.state::<heavy::Heavy>(heavy::queue_id()).await?;
        // Admission's reading: what the heavy queue granted left out, as the tick reads it.
        let load = self.load().await?;
        seen.reading = load.admission();
        seen.zombies = self.daemon_pid().map_or(0, |pid| load.zombies_of(pid));
        let gone = self.gone_holders(&seen.queue, |pid| load.alive(pid)).await?;
        seen.holders_gone = gone.into_iter().map(|(id, why)| (id, why.into())).collect();
        seen.given_back_ended = self.ended_of(seen.queue.given_back.iter().filter_map(|g| g.worker)).await?;
        let w = self.state::<watch::Watches>(watch::watch_id()).await?;
        seen.held = w.held.clone();
        seen.daemon = self.state::<daemon::Daemons>(daemon::daemon_id()).await?;
        seen.human = w.reports.iter().filter(|r| r.round > w.seen).filter_map(|r| r.human.clone()).collect();
        (seen.orphans, seen.unclosed) = self.orphans(&w).await?;
        seen.unrecorded = self.unrecorded().await?;
        seen.orphaned = self.orphaned().await?;
        seen.kept_dirs = self.work_dirs_kept();
        seen.notices_failing = self.notices_failing(&self.settings().await?).await?;
        seen.owner_chat_failed = self.chat_failed(&self.settings().await?).await?;
        seen.kills = self.kills(self.now() - doctor::KILL_SHOWN, self.now());
        let dead = self.engine.dead_letters(factorium_domain::tracker::TRACKER).await?;
        if !dead.is_empty() {
            seen.dead_letters.push((factorium_domain::tracker::TRACKER.into(), dead.len()));
        }
        Ok(seen)
    }

    /// Each ready issue no worker holds, of a listed checkout, as the
    /// daemon's next start reads it (claims are read, not cleared): whether
    /// it waits for a blocker or a claim, and why the kit cannot start it.
    async fn ready_seen(&self) -> Answer<Vec<doctor::ReadySeen>> {
        let mut ready = Vec::new();
        for r in self.rows(tracker::untaken()).await? {
            if self.checkout(&r.checkout).await.is_err() {
                continue;
            }
            let i = self.issue(&r.checkout, r.number).await?;
            let waits = i.claim.is_some() || !self.blockers(&i).await?.iter().all(|w| w.met.is_some());
            // As the daemon's next start does, any pick refused holds it.
            let kit = match waits {
                true => None,
                false => self.choice(&r.checkout, &i.on).await.err().map(|e| e.message),
            };
            ready.push(doctor::ReadySeen { issue: format!("{}#{}", r.checkout, r.number), waits, kit });
        }
        Ok(ready)
    }

    /// Each checkout at its cap (`workers_per_checkout`) that holds ready
    /// issues: its live workers (parked ones among them), the cap, and those
    /// issues (none urgent, starting ahead or waited for by a live worker of
    /// its checkout, none waiting for a blocker, its time or a claim), in
    /// the order they start.
    async fn capped(&self, ready: &[doctor::ReadySeen], cap: u64) -> Answer<Vec<Value>> {
        let workers = self.live_workers().await?;
        let live = self.live_on(&workers).await?;
        let mut held = std::collections::BTreeMap::<String, Vec<String>>::new();
        for r in admission::order(self.rows(tracker::untaken()).await?, &live) {
            let issue = format!("{}#{}", r.checkout, r.number);
            let waits = ready.iter().find(|s| s.issue == issue).is_none_or(|s| s.waits);
            if !waits && admission::capped(&live, &r, cap) {
                held.entry(r.checkout).or_default().push(issue);
            }
        }
        Ok(held
            .into_iter()
            .map(|(c, waiting)| json!({ "checkout": c, "live": live.on(&c), "cap": cap, "waiting": waiting }))
            .collect())
    }

    /// Every issue that waits for a person, oldest wait first: its title,
    /// the question its body asks, why, when it started waiting and who left
    /// it so.
    async fn asks(&self) -> Answer<Vec<Value>> {
        let asks = self.ask_notices().await?.into_iter().map(|a| {
            json!({
                "issue": a.issue,
                "title": a.title,
                "question": a.question,
                "why": a.why,
                "since": a.since,
                "utc": factorium_domain::when::utc(a.since),
                "by": a.by,
            })
        });
        Ok(asks.collect())
    }

    /// Every Decided record made after `since` (ms), in any issue's body or
    /// comment of any checkout, newest first, each with its number (`id`):
    /// read from the issue, its one home. Any record without a number takes
    /// one first ([`App::number_decided`]).
    pub(crate) async fn decided(&self, since: i64) -> Answer<Vec<Value>> {
        self.number_decided().await?;
        let records = self.records().await?.into_iter().filter(|f| f.at.is_some_and(|at| at > since));
        let mut found: Vec<Value> = records.map(|f| shown(&f)).collect();
        // Newest first; of one time, the later number first.
        found.sort_by_key(|d| std::cmp::Reverse((d["at"].as_i64(), d["id"].as_str().and_then(decided::parse))));
        Ok(found)
    }

    /// `decided`: the Decided records of the last 7 days, newest first; with
    /// `read`, marks every one made until now read, so doctor lists none of
    /// them; with `id` (`D17`, or `17`), that one record, whatever its age
    /// and whether it was read.
    pub async fn decided_view(&self, read: bool, id: Option<&str>) -> Answer {
        if let Some(name) = id {
            let n = number(name)?;
            let f = self.record(n).await?;
            let mut one = shown(&f);
            one["overruled"] = json!(self.overrules(n, &IssueRef::new(&f.checkout, f.number)).await?);
            return Ok(one);
        }
        if read {
            self.submit::<watch::MarkDecidedRead>(watch::ReadDecided {}).await?;
            let w = self.state::<watch::Watches>(watch::watch_id()).await?;
            return Ok(json!({ "read_until": w.decided_read, "utc": factorium_domain::when::utc(w.decided_read) }));
        }
        const WEEK: i64 = 7 * 24 * 60 * 60 * 1000;
        Ok(json!({ "decided": self.decided(self.now() - WEEK).await? }))
    }

    /// The findings, each with its fix; the reading; and the owner's part of
    /// the watch's reports, which this marks seen.
    pub(crate) async fn doctor_view(&self) -> Answer {
        // Boxed: a scenario polls doctor beside a gate on one thread's stack.
        let seen = Box::pin(self.seen()).await?;
        let settings = self.settings().await?;
        let inbox = self.inbox();
        let notices = self.state::<factorium_domain::notice::NoticeLog>(factorium_domain::notice::notices_id()).await?;
        let findings = doctor::findings(&seen, &settings, self.now());
        let w = self.state::<watch::Watches>(watch::watch_id()).await?;
        // Standing past its rounds: the watch gave up on it; the owner's now.
        let max = settings.get(factorium_domain::settings::Setting::RoundsMax) as u32;
        let unresolved: Vec<Value> = (w.unresolved(max))
            .map(|(key, e)| {
                let last = e.ended.as_ref().and_then(|d| d.report.clone());
                json!({ "key": key, "what": e.what, "rounds": e.rounds, "last_report": last })
            })
            .collect();
        if let Some(last) = w.reports.last() {
            self.submit::<watch::SeeHuman>(watch::Seen { round: last.round }).await?;
        }
        let unstarted = doctor::unstarted(&seen, &settings, self.now());
        let holds: Vec<_> =
            seen.lines.iter().filter_map(|l| Some((l.checkout.clone(), l.line.held.clone()?))).collect();
        let parked: Vec<Value> = (seen.waiting.iter().filter(|w| !w.parked.is_empty()))
            .map(|w| json!({ "worker": w.worker, "issue": w.issue, "why": w.why, "waits_for": w.parked }))
            .collect();
        // Ready issues no worker holds, not to start before their time.
        let mut timed = Vec::new();
        for r in self.rows(tracker::untaken()).await? {
            let i = self.issue(&r.checkout, r.number).await?;
            if let Some(at) = i.not_before.filter(|at| *at > self.now()) {
                let issue = format!("{}#{}", r.checkout, r.number);
                timed.push(json!({ "issue": issue, "until": at, "utc": factorium_domain::when::utc(at) }));
            }
        }
        let limited: Vec<Value> = (seen.waiting.iter())
            .filter_map(|w| Some(json!({ "worker": w.worker, "issue": w.issue, "why": w.why, "until": w.limited? })))
            .collect();
        let mut declared = Vec::new();
        for w in self.rows(tracker::workers(Some(worker::Status::Working), false)).await? {
            let wk = self.state::<worker::Workers>(w.worker).await?;
            if let Some(d) = wk.declared.filter(|d| d.until >= self.now()) {
                let issue = format!("{}#{}", w.checkout, w.number);
                declared.push(json!({ "worker": w.worker, "issue": issue, "why": d.why, "until": d.until }));
            }
        }
        let mut landing = Vec::new();
        for l in &seen.landing {
            let line = seen.landing.iter().filter(|o| o.checkout == l.checkout);
            let place = line.clone().position(|o| o.worker == l.worker).map_or(0, |i| i + 1);
            let issue = format!("{}#{}", l.checkout, l.number);
            let stacked = self.stacked(&l.checkout, &l.worker, &seen.queue).await?;
            landing.push(json!({ "worker": l.worker, "issue": issue, "place": place, "of": line.count(), "urgent": l.urgent, "stack": stacked }));
        }
        let idle: Vec<Value> =
            seen.lines.iter().map(|l| json!({ "checkout": l.checkout, "last": l.idle.last })).collect();
        let now = self.now();
        let mutants: Vec<Value> = (seen.lines.iter())
            .filter_map(|l| {
                let (number, until) = l.mutants.filter(|(_, until)| now < *until)?;
                let (issue, utc) = (format!("{}#{number}", l.checkout), factorium_domain::when::utc(until));
                Some(json!({ "checkout": l.checkout, "issue": issue, "until": until, "utc": utc, "left_s": (until - now) / 1000 }))
            })
            .collect();
        let promoted: Vec<Value> = (seen.lines.iter().filter(|l| l.line.promoted.is_some()))
            .map(|l| json!({ "checkout": l.checkout, "tip": l.line.promoted, "gated": l.line.gated }))
            .collect();
        let mut view = json!({
            // Each entry, and the resource it waits for, down or its slots all held, if one is.
            "heavy": seen.queue.entries.iter().map(|e| {
                let mut v = json!(e);
                v["waits_for"] = json!(seen.queue.down_for(e).map(|(name, _)| name).or(seen.queue.full_for(e)));
                v
            }).collect::<Vec<_>>(),
            // Each resource a heavy entry holds or waits for: its holder (since, until it
            // declared) and those waiting for it, in the order they start: each one's declared hold, its
            // window, and why it is not next.
            "resources": seen.queue.resources(self.now(), settings.order()),
            // Each checkout's last idle run that ended green or red.
            "idle": idle,
            // Each checkout's last promotion: its tip, and how its gate ran ("slow steps only, tip
            // gated green by <issue>'s landing", or "fast gate and slow steps").
            "promoted": promoted,
            "findings": findings,
            // Findings the watch's rounds did not end, each with its last report.
            "unresolved": unresolved,
            "human": seen.human,
            // Issues waiting for a person, oldest first: answer each with
            // `issue ready` (do it), `issue close` (don't), or `issue comment` then `ready`.
            "asks": self.asks().await?,
            // What deciders decided for the owner since `decided --read`, newest first.
            "decided": self.decided(w.decided_read).await?,
            // What goes to the owner on Feishu (docs/adr/0040): to whom, or why nothing is sent; how many were
            // sent, what fails to, and the last digest and the next.
            "notices": self.notices_view(&settings, &notices, &inbox),
            // What waits in lightbox for the owner's eyes (docs/adr/0055): each project, its pictures, since when, the
            // reviews agents wait on, and whether it is quiet; or why it is unread. When the next inbox card is due.
            "reviews": self.reviews_view(&settings, self.next_digest(&settings, &notices), &inbox),
            // The owner chat (docs/adr/0042): its directory, or why it is off; each chat's session, its terminal, messages
            // waiting and turn running since; what the turns of the last day took (ms, tokens); its last failure.
            "owner_chat": self.chat_view(&settings).await?,
            "holds": holds,
            // Promotions waiting for their mutants issue (where slimfit holds them at the base): the issue, and
            // until when (ms, UTC, seconds left), `mutants_bound` after its filing; past it, they go on without it.
            "mutants": mutants,
            // Each landing waiting, with its place in its checkout's line (the urgent first, then each
            // as it asked), and where it is in its checkout's stack: its depth (1 merged onto the proving
            // tip), the commit it merged onto, its merge, and its gate's state; none while it waits to be
            // stacked (docs/adr/0019-stacked-landing-gates.md). Landings go on while its checkout's
            // promotion or cut runs (docs/adr/0018-a-checkout-s-moves-run-apart.md).
            "landing": landing,
            // Waiting workers the watch parked behind what their issues wait for, not yet met.
            "parked": parked,
            // Each checkout at its cap of live workers (`workers_per_checkout`, those in landing and those parked
            // among them), with the ready issues waiting for one of them to end; an urgent one is not held, nor
            // one a parked worker of its checkout waits for (it starts past the cap).
            "capped": self.capped(&seen.ready, settings.get(factorium_domain::settings::Setting::WorkersPerCheckout)).await?,
            // Ready issues parked until their time (ms, and in UTC): none starts before it.
            "not_before": timed,
            // Waiting workers parked until their engine's limit resets, until when (ms).
            "limited": limited,
            "reading": seen.reading,
            // The daemon's last tick past half the hang bound: when, how long, its longest step (one a
            // failing tick failed in is `<step> (failed)`), its `error` if it failed, and the
            // quick ticks in a row since (a finding until five).
            "slow_tick": seen.daemon.slow,
            // Working workers waiting on a long command of their own, as they declared, until when (ms).
            "waiting": declared,
            "watch": { "terminal": w.terminal, "round": w.round, "episodes": w.episodes.len() },
        });
        // Ready issues wait and admission starts none: each reason it holds now. Absent while one could start.
        if !unstarted.is_empty() {
            view["unstarted"] = json!(unstarted);
        }
        Ok(view)
    }
}

/// A record as `decided` answers it: its fields, number, issue and when.
fn shown(f: &Found) -> Value {
    let at = f.at.unwrap_or_default();
    let mut v = json!(f.record);
    v["id"] = json!(f.id.map(decided::name));
    v["issue"] = json!(format!("{}#{}", f.checkout, f.number));
    (v["at"], v["utc"]) = (json!(at), json!(factorium_domain::when::utc(at)));
    v
}

/// The number a record's name says, refused (`bad_id`) unless it says one.
fn number(name: &str) -> Answer<u64> {
    decided::parse(name)
        .ok_or_else(|| Refusal::new("bad_id", format!("`{name}`: name a Decided record as D<n>, e.g. D17")))
}

impl App {
    /// Record `n`, whatever its age, any record without a number numbered
    /// first; refused (`no_record`) when no record has it.
    pub(crate) async fn record(&self, n: u64) -> Answer<Found> {
        self.number_decided().await?;
        let found = self.records().await?.into_iter().find(|f| f.id == Some(n));
        found.ok_or_else(|| Refusal::new("no_record", format!("no Decided record is {}", decided::name(n))))
    }

    /// Each overrule of record `n`, made in issue `of`, oldest first: the owner's overrule
    /// comment on `of` (`commented`), or on the follow-up filed to carry it out once `of` had
    /// closed (`filed`), as the tracker links it to `of`; a closed issue takes no comment. The
    /// one answer to whether a record is overruled: `decided` and the digest's marks ask it.
    pub(crate) async fn overrules(&self, n: u64, of: &IssueRef) -> Answer<Vec<Value>> {
        let filed = self.rows(tracker::filed_from(of)).await?.into_iter().filter(|r| r.overrules == Some(n));
        let mut on = vec![(of.clone(), "commented")];
        on.extend(filed.map(|r| (IssueRef::new(&r.checkout, r.number), "filed")));
        let mut all = Vec::new();
        for (at, how) in on {
            let owner =
                self.issue(&at.checkout, at.number).await?.comments.into_iter().filter(|c| c.by == Author::Owner);
            for c in owner {
                if let Some(text) = decided::overrule_in(n, &c.text) {
                    let utc = c.at.map(factorium_domain::when::utc);
                    all.push(json!({ "at": c.at, "utc": utc, "text": text, how: at }));
                }
            }
        }
        all.sort_by_key(|v| v["at"].as_i64());
        Ok(all)
    }

    /// `decided D<n> --overrule <text>`: the owner undoes record `name`. Its
    /// issue open, a comment as `issue comment` makes, the issue readied if it
    /// waits for a person; closed, a ready follow-up from the proving tip,
    /// the overrule the owner's comment on it.
    pub async fn decided_overrule(&self, name: &str, text: &str) -> Answer {
        if text.trim().is_empty() {
            return Err(Refusal::new("no_text", "say what the owner wants instead: --overrule \"<text>\""));
        }
        let n = number(name)?;
        let f = self.record(n).await?;
        let (checkout, number, id) = (f.checkout.as_str(), f.number, decided::name(n));
        let at = IssueRef::new(checkout, number);
        let status = self.issue(checkout, number).await?.status;
        if status != Status::Closed {
            let shown =
                self.issue_comment(checkout, number, &decided::overrule_comment(n, &f.record, text, false)).await?;
            if status == Status::WaitingForHuman {
                self.issue_ready(checkout, number).await?;
            }
            let (delivery, undelivered) = (&shown["delivery"], shown.get("undelivered"));
            return Ok(json!({ "id": id, "commented": at, "delivery": delivery, "undelivered": undelivered }));
        }
        let (title, body) = decided::overrule_issue(n, &f.record, &at, text);
        let new = self.file_from_tip(Filed { from: at.clone(), overrules: Some(n) }, &title, &body).await?;
        self.note(checkout, new.number, Author::Owner, &decided::overrule_comment(n, &f.record, text, true)).await?;
        Ok(json!({ "id": id, "filed": new, "on": at }))
    }
}
