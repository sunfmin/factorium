//! Goals (docs/adr/0069-a-goal-is-kept-in-factorium-and-done-when-installed.md):
//! every `goal` command, the goal an issue is of, what a worker says of the
//! issue it files from one, and the two cards the owner is sent. How a goal
//! stands is the domain's reading ([`Goal::read`]) of what is gathered here.

use std::collections::BTreeMap;

use factorium_domain::checkout::Checkouts;
use factorium_domain::goal::{
    self, At, Facts, Goal, GoalEvent, GoalList, Goals, Pace, Part, Seen, Stand, Standing, State, goals_id,
};
use factorium_domain::heavy::{Heavy, Queue, queue_id};
use factorium_domain::issue::{Filed, Issue, IssueRef, Issues, Status};
use factorium_domain::line::{self, Landing, Line, LineEvent, Lines, NoCut};
use factorium_domain::notice::{Key, Notice, Notices};
use factorium_domain::settings::{Settings, Time};
use factorium_domain::worker::{Status as WorkerStatus, Waiting, Workers};
use factorium_domain::{checkout_id, issue_id, line_id, tracker, watch};
use factum::{Aggregate, StreamId};
use serde_json::{Value, json};

use crate::{Answer, App, Refusal};

/// What an issue a worker files from a goal's is to that goal (`worker file --goal`).
#[derive(Clone, Debug)]
pub enum Share {
    /// A part of it, and what the owner will see once it is done, if said.
    Part(Option<String>),
    /// Beside it, such as a defect met on the way.
    Beside,
}

/// What a goal's reading asks of a checkout: its line, whether it cuts, why it makes
/// none as things are, if so, and whether it is off the list.
struct Cutting {
    line: Line,
    cuts: bool,
    never: Option<NoCut>,
    removed: bool,
}

impl App {
    pub(crate) async fn goals(&self) -> Answer<Goals> {
        self.state::<GoalList>(goals_id()).await
    }

    /// `goal add`: a goal of `name` and the owner's `words`, with `parts`.
    pub async fn goal_add(&self, name: &str, words: &str, parts: &[Part]) -> Answer {
        self.there(parts).await?;
        let new = goal::New { name: name.into(), words: words.into(), parts: parts.to_vec() };
        let events = self.decide::<goal::AddGoal>(new).await?;
        let added = events.iter().find_map(|e| match tracker::decode(e) {
            Ok(GoalEvent::GoalAdded { goal, .. }) => Some(goal),
            _ => None,
        });
        self.goal_show(added.expect("a goal just added")).await
    }

    /// `goal edit`: its name, its words, each if given.
    pub async fn goal_edit(&self, goal: u64, name: Option<&str>, words: Option<&str>) -> Answer {
        let (name, words) = (name.map(String::from), words.map(String::from));
        self.submit::<goal::EditGoal>(goal::Reword { goal, name, words }).await?;
        self.goal_show(goal).await
    }

    /// `goal put`: puts `parts` in, all or none; one of it already takes the line it is given.
    pub async fn goal_put(&self, goal: u64, parts: &[Part]) -> Answer {
        self.there(parts).await?;
        self.submit::<goal::PutIssues>(goal::Put { goal, parts: parts.to_vec() }).await?;
        self.goal_show(goal).await
    }

    /// `goal take`: takes `issues` out, all or none.
    pub async fn goal_take(&self, goal: u64, issues: &[IssueRef]) -> Answer {
        self.submit::<goal::TakeIssues>(goal::Take { goal, issues: issues.to_vec() }).await?;
        self.goal_show(goal).await
    }

    /// `goal drop`: the owner wants it no more, and why. Its issues stay as they are.
    pub async fn goal_drop(&self, goal: u64, why: &str) -> Answer {
        self.submit::<goal::DropGoal>(goal::Drop { goal, why: why.into() }).await?;
        self.goal_show(goal).await
    }

    /// `goal show`: how it stands now.
    pub async fn goal_show(&self, goal: u64) -> Answer {
        let goals = self.goals().await?;
        let g = goals.get(goal).map_err(factum::Error::Rejected)?;
        Ok(json!(self.standing(goal, g, &self.settings().await?).await?))
    }

    /// `goal list`: a line for each open goal; with `all`, each done or dropped too.
    pub async fn goal_list(&self, all: bool) -> Answer {
        Ok(json!(App::goals_view(&self.standings(all, &self.settings().await?).await?)))
    }

    pub(crate) async fn goal_findings(&self, s: &Settings, f: &mut Vec<watch::Found>) -> Answer<Vec<Standing>> {
        let goals = self.standings(false, s).await?;
        f.extend(goals.iter().filter_map(Standing::finding));
        Ok(goals)
    }

    /// Every open goal as it stands; with `all`, each done or dropped too.
    pub(crate) async fn standings(&self, all: bool, s: &Settings) -> Answer<Vec<Standing>> {
        let goals = self.goals().await?;
        let listed = goals.all.iter().filter(|(_, g)| all || g.kept.dropped.is_none());
        let roots = listed.clone().flat_map(|(_, g)| g.parts.iter().map(|p| p.issue.clone())).collect();
        let facts = self.goal_facts(roots, s).await?;
        Ok(listed.map(|(n, g)| g.read(*n, &facts)).filter(|g| all || g.state == State::Open).collect())
    }

    /// A line for each of `goals`, for `goal list` and doctor's `goals`.
    pub(crate) fn goals_view(goals: &[Standing]) -> Vec<Value> {
        goals
            .iter()
            .map(|g| {
                json!({
                    "goal": g.goal,
                    "name": g.kept.name,
                    "state": g.state,
                    "done": g.done.len(),
                    "of": g.of,
                    "under_way": g.under_way.len(),
                    "waiting": g.waiting.len(),
                    "asks": g.asks.iter().map(|a| &a.issue).collect::<Vec<_>>(),
                    "stuck": g.stuck.iter().map(|s| &s.issue).collect::<Vec<_>>(),
                    "when": { "from": g.when.from, "to": g.when.to, "why": g.when.why },
                })
            })
            .collect()
    }

    /// Refuses `parts` unless each is an issue there is.
    async fn there(&self, parts: &[Part]) -> Answer<()> {
        for p in parts {
            self.issue(&p.issue.checkout, p.issue.number).await?;
        }
        Ok(())
    }

    /// Where `i` stands, `c` its checkout's line.
    async fn stand(&self, i: &Issue, c: &Cutting, queue: &Queue) -> Answer<Stand> {
        let reason = i.reason.clone().unwrap_or_else(|| "closed".into());
        if i.status == Status::Closed {
            let landed = c.line.unpromoted.iter().chain(&c.line.uncut).find(|l| l.number == i.number);
            return Ok(match landed.filter(|_| c.cuts) {
                Some(l) => Stand::Uncut { since: l.at, never: c.never.clone() },
                None => Stand::Closed { finished: i.finished(), reason },
            });
        }
        if i.status == Status::WaitingForHuman {
            return Ok(Stand::Asks(i.reason.clone()));
        }
        let Some(w) = i.worker else { return Ok(Stand::Waits) };
        let wk = self.state::<Workers>(w).await?;
        let queued = |q: &Queue| q.entries.iter().any(|e| e.ask.asker.of() == Some(w) && e.started_at.is_none());
        let at = match wk.wait {
            Waiting::Parked(_) | Waiting::Limited { .. } => return Ok(Stand::Waits),
            Waiting::Watch => At::Watch,
            Waiting::None if wk.status == WorkerStatus::Ended => return Ok(Stand::Waits),
            Waiting::None if matches!(wk.status, WorkerStatus::Landing | WorkerStatus::Finishing) => At::Landing,
            // A declared wait is still the worker's own work.
            Waiting::None | Waiting::Declared(_) if queued(queue) => At::Queued,
            Waiting::None | Waiting::Declared(_) => At::Working,
        };
        // A worker not yet recorded started has no start to count from, not 1970.
        Ok(Stand::UnderWay { since: wk.started.map(|s| s.at), at })
    }

    /// Goal `n` as it stands now, read from its issues and every one they wait for.
    async fn standing(&self, n: u64, g: &Goal, s: &Settings) -> Answer<Standing> {
        let facts = self.goal_facts(g.parts.iter().map(|p| p.issue.clone()).collect(), s).await?;
        Ok(g.read(n, &facts))
    }

    /// One snapshot for this read. Goals on the same checkout share its line,
    /// recent landing history and any issues they both wait for.
    async fn goal_facts(&self, mut unread: Vec<IssueRef>, s: &Settings) -> Answer<Facts> {
        let mut facts = Facts { now: self.now(), ..Facts::default() };
        if unread.is_empty() {
            return Ok(facts);
        }
        let queue = self.state::<Heavy>(queue_id()).await?;
        let mut lines = BTreeMap::<String, Cutting>::new();
        while let Some(at) = unread.pop() {
            if facts.issues.contains_key(&at) {
                continue;
            }
            let i = self.state::<Issues>(issue_id(&at.checkout, at.number)).await?;
            if !i.opened() {
                continue;
            }
            if !lines.contains_key(&at.checkout) {
                lines.insert(at.checkout.clone(), self.cutting(&at.checkout, s).await?);
            }
            let cutting = &lines[&at.checkout];
            let stand = self.stand(&i, cutting, &queue).await?;
            let done = matches!(stand, Stand::Closed { .. });
            if !done && !cutting.removed && !facts.paces.contains_key(&at.checkout) {
                facts.paces.insert(at.checkout.clone(), self.pace(&at.checkout).await?);
            }
            if matches!(stand, Stand::Waits) && !cutting.removed {
                unread.extend(i.waits.iter().map(|a| IssueRef::new(&a.checkout, a.number)));
            }
            facts.issues.insert(at, Seen { title: i.title, stand, waits: i.waits, not_before: i.not_before });
        }
        for (name, c) in lines {
            if c.cuts {
                facts.cuts.insert(name.clone());
            }
            if c.removed {
                facts.removed.insert(name);
            }
        }
        Ok(facts)
    }

    /// An outstanding landing stays outstanding until the base is known
    /// to require no cut, or the cut has been installed. A checkout off the
    /// list falls back to whether it ever cut when its repo is gone, and
    /// opens no `no_checkout` failure.
    async fn cutting(&self, checkout: &str, s: &Settings) -> Answer<Cutting> {
        let line = self.state::<Lines>(line_id(checkout)).await?;
        let c = self.state::<Checkouts>(checkout_id(checkout)).await?;
        if !c.listed {
            let cuts = crate::declared_at(&self.host.git(&c.path), &c.fetched_base())
                .map_or_else(|_| line.cut.is_some(), |d| d.cut.is_some());
            let never = Some(NoCut::Stopped(format!("{checkout} is off the list")));
            return Ok(Cutting { line, cuts, never, removed: true });
        }
        let declared = crate::declared_at(&self.host.git(&c.path), &c.fetched_base());
        let (cuts, never) = match declared {
            Ok(d) => (d.cut.is_some(), line.no_cut(s.ms(Time::CutRetry))),
            Err(e) if e.of_store() => return Err(e),
            Err(e) => (true, Some(NoCut::Stopped(format!("cannot verify the cut of {checkout}: {e}")))),
        };
        Ok(Cutting { line, cuts, never, removed: false })
    }

    /// `checkout`'s landings, oldest first, each with when its cut was made.
    async fn landings_cut(&self, checkout: &str) -> Answer<Vec<(Landing, Option<i64>)>> {
        let events: Vec<(i64, LineEvent)> = self.timed(StreamId::new(Lines::NAME, line_id(checkout))).await?;
        Ok(line::landings(events.into_iter().map(|(_, e)| e)))
    }

    /// `checkout`'s pace, from its last landings.
    async fn pace(&self, checkout: &str) -> Answer<Pace> {
        let all = self.landings_cut(checkout).await?;
        let cut_after = all.iter().filter_map(|(l, cut)| Some((*cut)? - l.at));
        let cut_after: Vec<i64> = cut_after.rev().take(goal::RECENT).collect();
        let mut took = Vec::new();
        for (l, _) in all.iter().rev().take(goal::RECENT) {
            let attempt = self.issue(checkout, l.number).await?.attempts;
            let wk = self.state::<Workers>(factorium_domain::worker_id(checkout, l.number, attempt)).await?;
            took.extend(wk.started.map(|s| (l.at - s.at).max(0)));
        }
        Ok(Pace { took, cut_after })
    }

    /// How long done goal `g` took (ms): from when it was made, or its first
    /// issue filed if before, to its last issue closed or installed.
    async fn goal_took(&self, g: &Goal) -> Answer<i64> {
        let (mut from, mut to) = (g.kept.at, 0);
        let mut cut_at = BTreeMap::<&str, BTreeMap<u64, i64>>::new();
        for Part { issue, .. } in &g.parts {
            let (checkout, n) = (issue.checkout.as_str(), issue.number);
            if !cut_at.contains_key(checkout) {
                let cut = self.landings_cut(checkout).await?.into_iter();
                cut_at.insert(checkout, cut.filter_map(|(l, cut)| Some((l.number, cut?))).collect());
            }
            let history = self.history(issue).await?;
            from = from.min(history.filed_at);
            let closed = history.closed_at();
            to = to.max(closed.max(cut_at[checkout].get(&n).copied()).unwrap_or_default());
        }
        Ok((to - from).max(0))
    }

    /// The goal issue `number` of `checkout` is of, as its answers name it; `null`: none.
    pub(crate) fn goal_named(goals: &Goals, checkout: &str, number: u64) -> Value {
        let of = goals.of(&IssueRef::new(checkout, number));
        of.map_or(Value::Null, |(n, g, p)| json!({ "goal": n, "name": g.kept.name, "sees": p.sees }))
    }

    /// The goal the issue filed from `from` is put in, and what the owner
    /// sees of it: refused `part_unsaid` while `from` is of a goal and
    /// `share` does not say, and `no_goal` for a part while it is of none.
    pub(crate) async fn shared(&self, from: &IssueRef, share: Option<&Share>) -> Answer<Option<(u64, Option<String>)>> {
        let goals = self.goals().await?;
        match (goals.of(from), share) {
            (_, Some(Share::Beside)) | (None, None) => Ok(None),
            (Some((n, ..)), Some(Share::Part(sees))) => Ok(Some((n, sees.clone()))),
            (None, Some(Share::Part(_))) => {
                Err(Refusal::new("no_goal", format!("{from} is of no goal: run it again without `--goal`")))
            }
            (Some((n, g, _)), None) => {
                let why = format!(
                    "{from} is of goal {n}, {}, which the owner asked for so: \"{}\". Say what the issue you file is to \
                     it, and run it again. Work that goal needs before the owner has what they asked for: `--goal \
                     part`, with `--sees \"<what the owner will see once it is done, in their language>\"` where they \
                     will see it. Anything else, such as a defect met on the way: `--goal beside`",
                    g.kept.name, g.kept.words
                );
                Err(Refusal::new("part_unsaid", why))
            }
        }
    }

    /// Puts an issue just filed in the goal it was filed for, if one.
    pub(crate) async fn put_filed(&self, filed: IssueRef, to: Option<(u64, Option<String>)>) -> Answer<()> {
        let Some((goal, sees)) = to else { return Ok(()) };
        self.submit::<goal::PutIssues>(goal::Put { goal, parts: vec![Part::new(filed, sees)] }).await
    }

    /// Puts `filed`, filed again or to carry out an overrule, in the goal of the issue it is
    /// filed from, if that is of one: it is the same part of what the owner asked for.
    pub(crate) async fn put_refiled(&self, filed: &IssueRef, from: &Filed) -> Answer<()> {
        let goals = self.goals().await?;
        let to = goals.of(&from.from).map(|(n, _, p)| (n, p.sees.clone()));
        self.put_filed(filed.clone(), to).await
    }

    /// The goals' cards this tick, queued, each once: one done, and one that does not move and
    /// the watch did not clear ([`goal::uncleared`]). A goal told already is not read again.
    pub(crate) async fn notify_goals(&self, log: &Notices, w: &watch::Watch, settings: &Settings) -> Answer<()> {
        let mut due = Vec::new();
        for (n, g) in self.goals().await?.all.iter().filter(|(_, g)| g.kept.dropped.is_none() && !g.parts.is_empty()) {
            let done = Key::GoalDone { goal: *n, puts: g.puts };
            let check_done = !log.knows(&done) && self.all_closed(g).await?;
            let stuck = goal::uncleared(w, *n, settings, self.now())
                .map(|since| (Key::GoalStuck { goal: *n, since }, since))
                .filter(|(key, _)| !log.knows(key));
            if !check_done && stuck.is_none() {
                continue;
            }
            let goal = self.standing(*n, g, settings).await?;
            if check_done && goal.state == State::Done {
                let took = self.goal_took(g).await?;
                due.push((done, Notice::Goal(goal.told_done(took))));
            } else if let Some((key, since)) = stuck
                && !goal.stuck.is_empty()
            {
                due.push((key, Notice::Goal(goal.told_stuck(since))));
            }
        }
        self.queue(due).await
    }

    async fn all_closed(&self, g: &Goal) -> Answer<bool> {
        for Part { issue, .. } in &g.parts {
            if self.issue(&issue.checkout, issue.number).await?.status != Status::Closed {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
