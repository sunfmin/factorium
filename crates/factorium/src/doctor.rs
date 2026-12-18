//! Doctor holds the order of findings, their audiences and the operator's view.
//! To add a finding, gather and judge it in its concept's module. Only a
//! new source needs a line here, in the ordered list in [`App::diagnose`].

use factorium_domain::settings::{Setting, Settings};
use factorium_domain::start::{Kind, Until};
use factorium_domain::{outage, tracker, watch, worker};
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
            f.extend(self.admission_finding(&w, s));
            f.extend(self.account_findings().await?);
            let slow = self.daemon_findings(&load, s, f).await?;
            f.extend(self.dead_letters_finding().await?);
            let sessions = self.session_findings(&w, s.backend(), f).await?;
            f.extend(self.kept_findings(&checkouts).await?);
            f.extend(self.work_dir_findings(&checkouts, s.backend()));
            f.extend(sessions);
            f.extend(self.memguard_finding(&load.queue, s));
            self.tmp_findings(f).await?;

            let Some(mut view) = view else { return Ok(Some(Value::Null)) };
            let inbox = self.inbox();
            view["goals"] = Value::Array(App::goals_view(&goals));
            view["notices"] = self.notices_view(s, &notices, &inbox);
            view["reviews"] = self.reviews_view(self.next_digest(s, &notices), &inbox);
            view["owner_chat"] = self.chat_view(s, &chat);
            view["slow_tick"] = json!(slow);
            view["findings"] = json!(f);
            self.operator_view(view, &load, s, &w).await.map(Some)
        };
        // A scenario polls doctor beside a gate on one thread's stack.
        match Box::pin(read).await {
            Err(r) if operator && r.code == "store" => {
                let found = outage::finding(&r.message, &self.data().root().display().to_string());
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

    /// The rest of the operator's view. Only an operator marks reports seen.
    async fn operator_view(
        &self,
        mut view: Value,
        load: &crate::load::Load,
        settings: &Settings,
        w: &watch::Watch,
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
            self.submit::<watch::SeeHuman>(watch::Seen { round: last.round }).await?;
        }
        // The disk's line names the largest growth measured beside it: why it is full, not only that.
        let left = self.tmp_leftovers().await?;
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
        let mut declared = Vec::new();
        for w in self.rows(tracker::workers(Some(worker::Status::Working), false)).await? {
            let wk = self.state::<worker::Workers>(w.worker).await?;
            if let Some(d) = wk.wait.declared().filter(|d| d.until >= self.now()) {
                let issue = format!("{}#{}", w.checkout, w.number);
                declared.push(json!({ "worker": w.worker, "issue": issue, "why": d.why, "until": d.until }));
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
        // In plain words: `round: null` with episodes open does not say it.
        let not_running = (w.down.as_ref())
            .map(|d| format!("the watch is not running since {}: {}", factorium_domain::when::utc(d.since), d.why));
        // When the last round was: a watch that takes none shows it here first.
        let last_round = (w.round.as_ref().or(w.last_round.as_ref()))
            .map(|r| json!({ "n": r.n, "episode": r.episode, "at": r.at, "utc": factorium_domain::when::utc(r.at), "ended": r.ended }));
        view["watch"] = json!({
            "terminal": w.terminal, "round": w.round, "last_round": last_round, "episodes": w.episodes.len(),
            "not_running": not_running,
        });
        // Ready issues wait and admission starts none: each reason it holds now. Absent while one could start.
        if !unstarted.is_empty() {
            view["unstarted"] = json!(unstarted);
        }
        Ok(view)
    }
}
