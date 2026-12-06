//! The owner's inbox on lightbox (ADR 0055), read through `lightbox inbox` on PATH: a
//! look sent at once for each review an agent waits on, the daily inbox card with the
//! digest, and doctor's `reviews`. A lightbox missing or failing sends nothing that day;
//! doctor says why.

use std::time::Duration;

use factorium_domain::inbox::{self, Waiting};
use factorium_domain::notice::{Key, Notice, Notices};
use factorium_domain::settings::{Settings, Time};
use factorium_domain::when;
use serde_json::{Value, json};

use crate::feishu::Feishu;
use crate::{Answer, App};

/// The program every read runs.
const LIGHTBOX: &str = "lightbox";
/// How long a read may take before it is ended, and the inbox unread this pass.
const LIMIT: Duration = Duration::from_secs(10);
/// The day of the week a quiet project gets its line: Monday.
const WEEKLY: i64 = 1;

impl App {
    /// What `lightbox inbox` answers now, or why factorium reads nothing of it.
    pub(crate) fn inbox(&self) -> Result<Vec<Waiting>, String> {
        let programs = self.host.programs();
        if !programs.found(LIGHTBOX) {
            return Err("lightbox is not on PATH: no inbox card or look is sent".into());
        }
        let said = programs
            .run_within(LIGHTBOX, &["inbox"], LIMIT)
            .ok_or_else(|| format!("`lightbox inbox` did not answer within {}s", LIMIT.as_secs()))?;
        if !said.ok {
            let out = [said.err.trim(), said.out.trim()].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
            return Err(format!("`lightbox inbox` failed: {out}"));
        }
        inbox::read(&said.out)
    }

    /// The inbox's notices this tick: a look at each review an agent waits on, once each; and,
    /// `due` the digest's slot when it was cut this tick, the daily inbox card, queued so that
    /// one refused is tried again.
    pub(crate) async fn notify_inbox(
        &self,
        feishu: &Feishu<'_>,
        settings: &Settings,
        log: &Notices,
        due: Option<i64>,
        did: &mut Vec<Value>,
    ) -> Answer<()> {
        let Ok(waiting) = self.inbox() else { return Ok(()) };
        for look in inbox::looks(&waiting) {
            self.send_once(feishu, log, Key::Look(look.awaited.review), Notice::Look(look), did).await?;
        }
        let Some(slot) = due else { return Ok(()) };
        let weekly = when::weekday(slot, feishu.offset) == WEEKLY;
        if let Some(card) = inbox::daily(waiting, feishu.now, settings.ms(Time::InboxQuiet), weekly) {
            self.queue(vec![(Key::Inbox(slot), Notice::Inbox(card))]).await?;
            did.extend(self.send_queued(feishu).await?);
        }
        Ok(())
    }

    /// Doctor's `reviews`: what `lightbox inbox` answers now, each project with how many
    /// pictures wait, since when, the reviews agents wait on and whether it is quiet; or why
    /// it is unread. And when the next inbox card is due: with the next digest, and the next
    /// Monday's for a quiet project.
    pub(crate) async fn reviews_view(&self, settings: &Settings, read: &Result<Vec<Waiting>, String>) -> Answer<Value> {
        let now = self.now();
        let offset = self.host.utc_offset(now);
        let next = self.next_digest(settings).await?;
        let mut weekly = next;
        while when::weekday(weekly, offset) != WEEKLY {
            weekly += 24 * 60 * 60 * 1000;
        }
        let (next, weekly) = (when::utc(next), when::utc(weekly));
        let quiet = settings.ms(Time::InboxQuiet);
        Ok(match read {
            Err(why) => json!({ "why": why, "next": next, "next_quiet": weekly }),
            Ok(waiting) => {
                let projects: Vec<Value> = waiting
                    .iter()
                    .map(|w| {
                        json!({
                            "project": w.project,
                            "pictures": w.pictures,
                            "since": w.since.map(when::utc),
                            "awaited": w.awaited.iter().map(|a| a.review).collect::<Vec<_>>(),
                            "quiet": w.quiet(now, quiet),
                        })
                    })
                    .collect();
                json!({ "read": when::utc(now), "projects": projects, "next": next, "next_quiet": weekly })
            }
        })
    }
}
