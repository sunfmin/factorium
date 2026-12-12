//! Doctor holds the order of findings, their audiences and the operator's view.
//! To add a finding, gather and judge it in its concept's module. Only a
//! new source needs a line here, in the ordered list in [`App::diagnose`].

use factorium_domain::issue::{Author, Filed, IssueRef, Status};
use factorium_domain::settings::{Setting, Settings};
use factorium_domain::start::Until;
use factorium_domain::{decided, outage, tracker, watch, worker};
use factum::Value;
use serde_json::json;

use crate::issues::Found;
use crate::{Answer, App, Refusal};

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
            self.memguard_findings(&load.queue, f);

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
        let unstarted: Vec<&String> = verdicts.unstarted().into_iter().map(|r| &r.why).collect();
        // Ready issues no worker holds, not to start before their time.
        let timed: Vec<Value> = (verdicts.timed())
            .map(|(issue, at)| json!({ "issue": issue, "until": at, "utc": factorium_domain::when::utc(at) }))
            .collect();
        let ready: Vec<Value> = (verdicts.all.iter())
            .map(|v| json!({ "issue": v.ready.issue(), "urgent": v.ready.row.urgent, "holds": v.holds }))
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
                    v
                })
                .collect(),
        );
        view["resources"] = json!(queue.resources(self.now(), settings.order()));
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
        view["watch"] = json!({ "terminal": w.terminal, "round": w.round, "episodes": w.episodes.len() });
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
