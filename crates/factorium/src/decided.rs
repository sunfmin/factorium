//! Decided records live in their issues (ADR 0024). One pass reads them
//! and fills any missing numbers before a caller selects a window or a name.

use factorium_domain::decided::Given;
use factorium_domain::issue::{Author, Filed, IssueEvent, IssueRef, Issues, NumberDecided, Place, Status};
use factorium_domain::notice::{Digest, Entry};
use factorium_domain::{decided, issue_id, tracker, watch, when};
use factum::Aggregate;
use serde_json::{Value, json};

use crate::{Answer, App, Refusal};

pub(crate) struct DecidedRecord {
    issue: IssueRef,
    at: Option<i64>,
    place: Place,
    id: Option<u64>,
    pub record: decided::Record,
}

impl App {
    pub(crate) async fn decided_numbers(&self) -> Answer<Given> {
        self.state::<decided::Numbers>(decided::numbers_id()).await
    }

    /// At daemon start or before the first allocation by a standalone command.
    pub(crate) async fn sweep_decided(&self) -> Answer<()> {
        let given = self.decided_numbers().await?;
        if !given.swept {
            self.records(&given).await?;
        }
        Ok(())
    }

    /// The next `count` numbers of the host's Decided records, once the
    /// records made before numbers were given have theirs ([`App::sweep_decided`]).
    pub(crate) async fn give_numbers(&self, count: usize) -> Answer<Vec<u64>> {
        if count == 0 {
            return Ok(Vec::new());
        }
        self.sweep_decided().await?;
        self.numbers(count, false).await
    }

    /// `count` numbers given, as the sequence recorded them.
    async fn numbers(&self, count: usize, sweep: bool) -> Answer<Vec<u64>> {
        let events = self.decide::<decided::GiveNumbers>(decided::Give { count: count as u64, sweep }).await?;
        match events.first().map(tracker::decode).transpose().map_err(crate::fail("bad_event"))? {
            Some(decided::NumbersEvent::NumbersGiven { from, count, .. }) => Ok((from..from + count).collect()),
            _ => Ok(Vec::new()),
        }
    }

    async fn records(&self, given: &Given) -> Answer<Vec<DecidedRecord>> {
        let mut found = Vec::new();
        for r in self.rows(tracker::issues(None, true)).await? {
            let at = IssueRef { checkout: r.checkout, number: r.number };
            self.collect_decided(&at, given, &mut found).await?;
        }
        self.number_decided(&mut found, given).await?;
        Ok(found)
    }

    async fn collect_decided(&self, at: &IssueRef, given: &Given, found: &mut Vec<DecidedRecord>) -> Answer<()> {
        let issue = self.issue(&at.checkout, at.number).await?.numbered(given);
        let records = issue.records();
        let filed = match records.first() {
            Some((Place::Body, ..)) => {
                let stream = factum::StreamId::new(Issues::NAME, issue_id(&at.checkout, at.number));
                Some(self.engine.history(&stream).await?.first().map_or(0, |e| e.meta.now.0))
            }
            _ => None,
        };
        for (place, id, record) in records {
            let made = match place {
                Place::Body => filed,
                Place::Comment(c) => issue.comments[c].at,
            };
            found.push(DecidedRecord { issue: at.clone(), at: made, place, id, record });
        }
        Ok(())
    }

    /// Reserve in time order and fill the same records the reader will use.
    /// A failed write leaves a gap that the next read repairs even after the sweep.
    async fn number_decided(&self, records: &mut Vec<DecidedRecord>, given: &Given) -> Answer<()> {
        let mut open: Vec<_> = records.iter_mut().filter(|f| f.id.is_none()).collect();
        if open.is_empty() && given.swept {
            return Ok(());
        }
        open.sort_by_key(|f| f.at.unwrap_or(0));
        let ids = self.numbers(open.len(), !given.swept).await?;
        let mut placed = std::collections::BTreeMap::new();
        for (f, id) in open.into_iter().zip(ids) {
            f.id = Some(id);
            let n = placed.entry(&f.issue).or_insert_with(|| decided::Numbering {
                checkout: f.issue.checkout.clone(),
                number: f.issue.number,
                body: Vec::new(),
                comments: Vec::new(),
            });
            match f.place {
                Place::Body => n.body.push(decided::Mark::of(&f.record, id)),
                Place::Comment(c) => n.comments.push((c, id)),
            }
        }
        // Another reader may have numbered a record first. Trust our reserved
        // IDs only where the issue accepted them, refreshing just contested issues.
        let (mut raced, mut closed) = (Vec::new(), Vec::new());
        for (at, n) in placed {
            let events = match self.decide::<NumberDecided>(&n).await {
                Err(r) if r.code == "ended" => {
                    closed.push(n);
                    continue;
                }
                result => result?,
            };
            let accepted = events.first().map(tracker::decode).transpose().map_err(crate::fail("bad_event"))?;
            if !matches!(accepted, Some(IssueEvent::DecidedNumbered { body, comments })
                if body == n.body && comments == n.comments)
            {
                raced.push(at.clone());
            }
        }
        if closed.is_empty() && raced.is_empty() {
            return Ok(());
        }
        let place = decided::Place { placed: closed };
        self.submit::<decided::PlaceNumbers>(&place).await?;
        let now = self.decided_numbers().await?;
        // Closed issues take their first placement on the sequence itself.
        if !now.placed[given.placed.len()..].starts_with(&place.placed) {
            raced.extend(place.placed.into_iter().map(|n| IssueRef { checkout: n.checkout, number: n.number }));
        }
        records.retain(|f| !raced.contains(&f.issue));
        for at in raced {
            self.collect_decided(&at, &now, records).await?;
        }
        Ok(())
    }

    /// A window excludes its start and includes its end. Older comments with
    /// no time remain addressable by number alone.
    async fn decided_window(&self, from: i64, until: i64) -> Answer<Vec<DecidedRecord>> {
        let mut records = self.records(&self.decided_numbers().await?).await?;
        records.retain(|f| f.at.is_some_and(|at| at > from && at <= until));
        Ok(records)
    }

    /// The operator and the weekly view list the newest first, breaking ties by number.
    pub(crate) async fn decided(&self, since: i64) -> Answer<Vec<Value>> {
        let mut records = self.decided_window(since, i64::MAX).await?;
        records.sort_by_key(|f| std::cmp::Reverse((f.at, f.id)));
        Ok(records.iter().map(shown).collect())
    }

    pub(crate) async fn digested(&self, from: i64, until: i64) -> Answer<Vec<Entry>> {
        let records = self.decided_window(from, until).await?;
        let entries =
            records.iter().filter_map(|f| Some(Entry::of(&f.record, f.id?, &f.issue.checkout, f.issue.number)));
        Ok(entries.collect())
    }

    /// The records of digest part `d` overruled, as [`App::overrules`] answers each.
    pub(crate) async fn overruled_on(&self, d: &Digest) -> Answer<Vec<String>> {
        let mut overruled = Vec::new();
        for e in &d.entries {
            let Some(n) = decided::parse(&e.id) else { continue };
            if !self.overrules(n, &e.issue).await?.is_empty() {
                overruled.push(e.id.clone());
            }
        }
        Ok(overruled)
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
            one["overruled"] = json!(self.overrules(n, &f.issue).await?);
            return Ok(one);
        }
        if read {
            self.submit::<watch::MarkDecidedRead>(watch::ReadDecided {}).await?;
            let w = self.state::<watch::Watches>(watch::watch_id()).await?;
            return Ok(json!({ "read_until": w.decided_read, "utc": when::utc(w.decided_read) }));
        }
        const WEEK: i64 = 7 * when::DAY;
        Ok(json!({ "decided": self.decided(self.now() - WEEK).await? }))
    }

    /// Record `n`, whatever its age, any record without a number numbered
    /// first; refused (`no_record`) when no record has it.
    pub(crate) async fn record(&self, n: u64) -> Answer<DecidedRecord> {
        let records = self.records(&self.decided_numbers().await?).await?;
        let found = records.into_iter().find(|f| f.id == Some(n));
        found.ok_or_else(|| Refusal::new("no_record", format!("no Decided record is {}", decided::name(n))))
    }

    /// Each overrule of record `n`, made in issue `of`, oldest first: the owner's overrule
    /// comment on `of` (`commented`), or on the follow-up filed to carry it out once `of` had
    /// closed (`filed`), as the tracker links it to `of`; a closed issue takes no comment. The
    /// one answer to whether a record is overruled: `decided` and the digest's marks ask it.
    async fn overrules(&self, n: u64, of: &IssueRef) -> Answer<Vec<Value>> {
        let filed = self.rows(tracker::filed_from(of)).await?.into_iter().filter(|r| r.overrules == Some(n));
        let mut on = vec![(of.clone(), "commented")];
        on.extend(filed.map(|r| (IssueRef::new(&r.checkout, r.number), "filed")));
        let mut all = Vec::new();
        for (at, how) in on {
            let owner =
                self.issue(&at.checkout, at.number).await?.comments.into_iter().filter(|c| c.by == Author::Owner);
            for c in owner {
                if let Some(text) = decided::overrule_in(n, &c.text) {
                    let utc = c.at.map(when::utc);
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
        self.overrule(&f, n, text).await.map(|(answer, _)| answer)
    }

    /// Both the CLI and a digest tap act on the record they already read.
    pub(crate) async fn overrule(&self, f: &DecidedRecord, n: u64, text: &str) -> Answer<(Value, IssueRef)> {
        let at = &f.issue;
        let (checkout, number, id) = (at.checkout.as_str(), at.number, decided::name(n));
        let status = self.issue(checkout, number).await?.status;
        if status != Status::Closed {
            let shown =
                self.issue_comment(checkout, number, &decided::overrule_comment(n, &f.record, text, false)).await?;
            if status == Status::WaitingForHuman {
                self.issue_ready(checkout, number).await?;
            }
            let (delivery, undelivered) = (&shown["delivery"], shown.get("undelivered"));
            return Ok((
                json!({ "id": id, "commented": at, "delivery": delivery, "undelivered": undelivered }),
                at.clone(),
            ));
        }
        let (title, body) = decided::overrule_issue(n, &f.record, at, text);
        let new = self.file_from_tip(Filed { from: at.clone(), overrules: Some(n) }, &title, &body).await?;
        self.note(checkout, new.number, Author::Owner, &decided::overrule_comment(n, &f.record, text, true)).await?;
        Ok((json!({ "id": id, "filed": new, "on": at }), new))
    }
}

/// A record as `decided` answers it: its fields, number, issue and when.
fn shown(f: &DecidedRecord) -> Value {
    let at = f.at.unwrap_or_default();
    let mut v = json!(f.record);
    v["id"] = json!(f.id.map(decided::name));
    v["issue"] = json!(f.issue);
    (v["at"], v["utc"]) = (json!(at), json!(when::utc(at)));
    v
}

/// The number a record's name says, refused (`bad_id`) unless it says one.
fn number(name: &str) -> Answer<u64> {
    decided::parse(name)
        .ok_or_else(|| Refusal::new("bad_id", format!("`{name}`: name a Decided record as D<n>, e.g. D17")))
}
