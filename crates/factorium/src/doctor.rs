//! Doctor holds the order of findings, their audiences and the operator's view.
//! To add a finding, gather and judge it in its concept's module. Only a
//! new source needs a line here, in the ordered list in [`App::diagnose`].

use factorium_domain::settings::{Setting, Settings};
use factorium_domain::start::{Kind, Until};
use factorium_domain::tmp::Leftovers;
use factorium_domain::watch::Found;
use factorium_domain::worker::{Status, Waiting, Workers};
use factorium_domain::{tracker, watch, worker};
use serde_json::{Value, json};

use crate::{Answer, App};

/// Who asks doctor. A look takes typed findings straight to its episodes.
pub enum Audience<'a> {
    Operator {
        /// The CLI checks the daemon. A process running the ticks itself has none to probe.
        probe_daemon: bool,
    },
    Watch {
        settings: &'a Settings,
        findings: &'a mut Vec<watch::Found>,
    },
}

impl App {
    /// Doctor when running the ticks in process, without a separate daemon to probe.
    pub async fn doctor(&self) -> Answer {
        self.diagnose(Audience::Operator { probe_daemon: false }).await
    }

    /// Only the operator sees `daemon:none` (first) or an outage (alone).
    /// The daemon runs the watch's look and handles a failed look outside the store.
    pub async fn diagnose(&self, audience: Audience<'_>) -> Answer {
        Ok(self.diagnose_since(audience, None).await?.expect("an unconditional diagnosis"))
    }

    /// Before the next scheduled look, stop if no wait has changed since the last one.
    pub(crate) async fn diagnose_since(&self, audience: Audience<'_>, since: Option<i64>) -> Answer<Option<Value>> {
        let operator = !matches!(audience, Audience::Watch { .. });
        let probe_daemon = matches!(audience, Audience::Operator { probe_daemon: true });
        let read = async {
            let mut view = operator.then(|| json!({}));
            let mut own = Vec::new();
            let settings;
            let (s, f) = match audience {
                Audience::Watch { settings, findings } => (settings, findings),
                Audience::Operator { probe_daemon } => {
                    settings = self.settings().await?;
                    if probe_daemon {
                        own.extend(self.daemon_absent(&settings));
                    }
                    (&settings, &mut own)
                }
            };
            if !self.waiting_findings(f, view.as_mut(), since).await? {
                return Ok(None);
            }
            let load = self.load().await?;
            let checkouts = self.listed().await?;
            let w = self.state::<watch::Watches>(watch::watch_id()).await?;

            let stalls = self.line_findings(&checkouts, &load.queue, s, f, view.as_mut()).await?;
            let goals = Box::pin(self.goal_findings(s, f)).await?;
            let resources = self.heavy_findings(&load, s, f).await?;
            let notices = self.notice_findings(s, operator, f).await?;
            let chat = self.chat_findings(s, f).await?;
            f.extend(stalls);
            f.extend(resources);
            let starting = self.starting(&self.live_workers().await?).await?;
            self.start_findings(&starting, f);
            f.extend(self.admission_finding(&w, s));
            f.extend(self.account_findings().await?);
            let (slow, kept_sleep) = self.daemon_findings(operator, &checkouts, s, f).await?;
            f.extend(self.dead_letters_finding().await?);
            let sessions = self.session_findings(&w, s.backend(), f).await?;
            f.extend(self.kept_findings(&checkouts, (!operator).then_some(&w)).await?);
            f.extend(self.work_dir_findings(&checkouts, s.backend()));
            f.extend(sessions);
            f.extend(self.memguard_finding(&load.queue, s));
            let left = self.tmp_leftovers().await?;
            left.findings(self.now(), |c| checkouts.iter().any(|x| x.name == c), f);

            if let Some(sleep) = self.active_sleep(kept_sleep.as_ref(), probe_daemon) {
                let under_way = !self.live_workers().await?.is_empty()
                    || w.round.is_some()
                    || !load.queue.entries.is_empty()
                    || f.iter().any(|found| factorium_domain::daemon::caused_by_sleep(&found.key));
                if under_way {
                    f.retain(|found| !factorium_domain::daemon::caused_by_sleep(&found.key));
                    let at = usize::from(f.first().is_some_and(|found| found.key == "daemon:none"));
                    f.insert(at, sleep.finding());
                }
            }

            let Some(mut view) = view else { return Ok(Some(Value::Null)) };
            let inbox = self.inbox();
            view["goals"] = Value::Array(App::goals_view(&goals));
            view["notices"] = self.notices_view(s, &notices, &inbox);
            view["reviews"] = self.reviews_view(self.next_digest(s, &notices), &inbox);
            view["owner_chat"] = self.chat_view(s, &chat);
            view["slow_tick"] = json!(slow);
            view["starting"] = (starting.iter())
                .map(|(i, since)| {
                    let issue = format!("{}#{}", i.checkout, i.number);
                    json!({ "issue": issue, "since": since, "utc": factorium_domain::when::utc(*since) })
                })
                .collect();
            view["findings"] = json!(f);
            self.operator_view(view, &load, s, &w, &left).await.map(Some)
        };
        // A scenario polls doctor beside a gate on one thread's stack.
        match Box::pin(read).await {
            Err(r) if operator && r.code == "store" => {
                let found = watch::Outage::finding(&r.message, &self.data().root().display().to_string());
                Ok(Some(json!({ "findings": [found], "unreadable": r.to_string() })))
            }
            other => other,
        }
    }

    /// Every issue that waits for a person, oldest wait first: its title,
    /// the question its body asks, why, when it started waiting and who left
    /// it so.
    async fn asks(&self) -> Answer<Vec<Value>> {
        let asks = self.ask_notices(&mut Default::default()).await?;
        let shown = |a: &factorium_domain::notice::Ask| {
            let mut v = json!(a);
            v["utc"] = json!(factorium_domain::when::utc(a.since));
            v
        };
        Ok(asks.iter().map(shown).collect())
    }

    /// A single pass over waiting workers supplies doctor's findings and the
    /// latest change that calls the watch before its next scheduled look.
    /// A refused done has its own episode, ahead of all ordinary waits,
    /// even when the worker is parked or waiting on a limit.
    async fn waiting_findings(&self, f: &mut Vec<Found>, view: Option<&mut Value>, since: Option<i64>) -> Answer<bool> {
        let mut due = since.is_none();
        let mut waiting = Vec::new();
        for row in self.rows(tracker::workers(Some(Status::Waiting), false)).await? {
            let wk = self.state::<Workers>(row.worker).await?;
            let on = self.issue(&row.checkout, row.number).await?;
            due |= Some(row.state.since) > since || wk.done_refused > since;
            let heard = on
                .heard_since(row.state.since)
                .map(|n| {
                    due |= n.at > since;
                    n.text.clone()
                })
                .collect();
            waiting.push((row, wk.wait, wk.done_refused, on, heard));
        }
        if !due {
            return Ok(false);
        }

        let (mut parked, mut limited, mut ordinary) = (Vec::new(), Vec::new(), Vec::new());
        for (row, wait, refused, on, heard) in waiting {
            let (id, issue, why) =
                (row.worker, format!("{}#{}", row.checkout, row.number), row.state.why.unwrap_or_default());
            // A limited worker's issue can also have unmet blockers. Show
            // both to the operator, but only the reset can release it.
            let mut waits = Vec::new();
            if wait.parked() {
                for w in self.blockers(&on).await?.into_iter().filter(|w| w.met.is_none()) {
                    waits.push(json!({"on": w.on, "why": w.why}));
                }
                if view.is_some() && !waits.is_empty() {
                    parked.push(json!({"worker": id, "issue": issue, "why": why, "waits_for": waits}));
                }
            }
            let ordinary_wait = match wait {
                Waiting::Limited { until } => {
                    if view.is_some() {
                        limited.push(json!({"worker": id, "issue": issue, "why": why, "until": until}));
                    }
                    false
                }
                Waiting::Parked(_) => waits.is_empty(),
                Waiting::Watch => true,
                Waiting::None | Waiting::Declared(_) => continue,
            };
            if refused.is_some() {
                f.push(Found {
                    heard,
                    ..Found::new(
                        format!("worker:{id}:done"),
                        format!(
                            "worker {id} on {issue} ran `factorium worker done` while it waited, refused: it says its \
                             work is committed. It waits because: {why}"
                        ),
                        "read its worktree and the comments on its issue; if its work is done, `factorium watch \
                         restart` it (then it runs done again), else restart it told what is left, or leave its issue \
                         to a person (`issue wait-for-human`)",
                    )
                });
            } else if ordinary_wait {
                ordinary.push(Found {
                    heard,
                    ..Found::new(
                        format!("worker:{id}"),
                        format!("worker {id} on {issue} waits: {why}"),
                        "read its terminal and worktree and the comments on its issue; fix what stops it, then \
                         `factorium watch restart` or `tell` it, or leave its issue to a person (`issue wait-for-human`)",
                    )
                });
            }
        }
        f.extend(ordinary);
        if let Some(v) = view {
            v["parked"] = Value::Array(parked);
            v["limited"] = Value::Array(limited);
        }
        Ok(true)
    }

    /// The rest of the operator's view. Only an operator marks reports seen.
    async fn operator_view(
        &self,
        mut view: Value,
        load: &crate::load::Load,
        settings: &Settings,
        w: &watch::Watch,
        left: &Leftovers,
    ) -> Answer {
        let reading = load.reading();
        let verdicts = self.verdicts(&self.live_workers().await?, settings, &reading, Until::All).await?;
        // Standing past its rounds: the watch gave up on it; the owner's now.
        let max = settings.get(Setting::RoundsMax) as u32;
        let unresolved: Vec<Value> = (w.unresolved(max))
            .map(|(key, e)| {
                let last = e.ended.as_ref().and_then(|d| d.report.clone());
                json!({ "key": key, "what": e.what, "rounds": e.rounds, "last_report": last })
            })
            .collect();
        if let Some(last) = w.reports.last() {
            self.submit::<watch::SeeHuman>(last.round).await?;
        }
        // The disk's line names the largest growth measured beside it: why it is full, not only that.
        let unstarted: Vec<String> = (verdicts.unstarted().into_iter())
            .map(|r| if r.kind == Kind::Disk { left.beside_disk(&r.why, self.now()) } else { r.why.clone() })
            .collect();
        // Ready issues no worker holds, not to start before their time.
        let timed: Vec<Value> = (verdicts.timed())
            .map(|(issue, at)| json!({ "issue": issue, "until": at, "utc": factorium_domain::when::utc(at) }))
            .collect();
        let ready: Vec<Value> = (verdicts.all.iter())
            .map(|v| {
                let row = &v.ready.row;
                json!({ "issue": v.ready.issue(), "urgent": row.urgent, "ahead": row.ahead, "holds": v.holds })
            })
            .collect();
        let (mut declared, mut readers) = (Vec::new(), Vec::new());
        for w in self.live_workers().await? {
            let wk = self.state::<worker::Workers>(w.worker).await?;
            let issue = format!("{}#{}", w.checkout, w.number);
            let working = wk.status == Status::Working;
            if let Some(d) = wk.wait.declared().filter(|d| working && d.until >= self.now()) {
                declared.push(json!({ "worker": w.worker, "issue": issue, "why": d.why, "until": d.until }));
            }
            for r in &wk.readers_ended {
                let utc = factorium_domain::when::utc(r.at);
                readers.push(json!({ "worker": w.worker, "issue": issue, "pid": r.pid, "command": r.command, "at": r.at, "utc": utc }));
            }
        }
        // Each entry and the resource it waits for, down or its slots all held.
        let queue = &load.queue;
        view["heavy"] = Value::Array(
            queue
                .entries
                .iter()
                .map(|e| {
                    let mut v = json!(e);
                    v["waits_for"] = json!(queue.down_for(e).map(|(name, _)| name).or(queue.full_for(e)));
                    v["held_why"] = json!(e.held.last().map(|h| &h.why).filter(|why| !why.is_empty()));
                    v
                })
                .collect(),
        );
        view["resources"] = json!(queue.resources(self.now(), settings.order(), &settings.resources));
        view["unresolved"] = Value::Array(unresolved);
        view["human"] =
            json!(w.reports.iter().filter(|r| r.round > w.seen).filter_map(|r| r.human.as_ref()).collect::<Vec<_>>());
        view["asks"] = Value::Array(self.asks().await?);
        view["decided"] = Value::Array(self.decided(w.decided_read).await?);
        view["capped"] = json!(verdicts.capped());
        view["ready"] = Value::Array(ready);
        view["not_before"] = Value::Array(timed);
        view["reading"] = json!(reading);
        view["waiting"] = Value::Array(declared);
        view["readers_ended"] = Value::Array(readers);
        // In plain words: `round: null` with episodes open does not say it.
        let not_running = (w.down.as_ref())
            .map(|d| format!("the watch is not running since {}: {}", factorium_domain::when::utc(d.since), d.why));
        // When the last round was: a watch that takes none shows it here first.
        let last_round = (w.round.as_ref().or(w.last_round.as_ref()))
            .map(|r| json!({ "n": r.n, "episode": r.episode, "at": r.at, "utc": factorium_domain::when::utc(r.at), "ended": r.ended }));
        view["watch"] = json!({
            "terminal": w.session.as_ref().map(|st| &st.terminal), "round": w.round, "last_round": last_round, "episodes": w.episodes.len(),
            "not_running": not_running,
        });
        // Ready issues wait and admission starts none: each reason it holds now. Absent while one could start.
        if !unstarted.is_empty() {
            view["unstarted"] = json!(unstarted);
        }
        Ok(view)
    }
}
