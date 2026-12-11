//! The owner's inbox on lightbox (ADR 0055), read through `lightbox inbox` on PATH: a
//! look sent at once for each review an agent waits on, the daily inbox card with the
//! digest, and doctor's `reviews`. A lightbox missing or failing sends nothing that day;
//! doctor says why.

use factorium_domain::inbox::{self, Waiting};
use factorium_domain::notice::{Key, Notice};
use factorium_domain::when;
use factorium_host::lightbox::{Lightbox, Unread};
use serde_json::{Value, json};

use crate::feishu::Feishu;
use crate::{Answer, App};

impl App {
    /// What `lightbox inbox` answers now, or why factorium reads nothing of it.
    pub(crate) fn inbox(&self) -> Result<Vec<Waiting>, String> {
        Lightbox(self.host.programs()).inbox().map_err(|unread| match unread {
            Unread::Missing => "lightbox is not on PATH: no inbox card or look is sent".into(),
            Unread::Failed(why) => why,
        })
    }

    /// The inbox's notices this tick, queued: a look at each review an agent waits on, once
    /// each; and, `due` the digest's slot when it was cut this tick, the daily inbox card.
    pub(crate) async fn notify_inbox(&self, feishu: &Feishu<'_>, due: Option<i64>) -> Answer<()> {
        let Ok(waiting) = self.inbox() else { return Ok(()) };
        let looks = inbox::looks(&waiting).map(|l| (Key::Look(l.awaited.review), Notice::Look(l)));
        self.queue(looks.collect()).await?;
        let Some(slot) = due else { return Ok(()) };
        if let Some(card) = inbox::daily(waiting, feishu.now) {
            self.queue(vec![(Key::Inbox(slot), Notice::Inbox(card))]).await?;
        }
        Ok(())
    }

    /// Doctor's `reviews`: each project `lightbox inbox` answers now with something new to the
    /// owner, or a review an agent waits on; or why it is unread. And when the next inbox card is
    /// due: with the next digest.
    pub(crate) fn reviews_view(&self, next: i64, read: &Result<Vec<Waiting>, String>) -> Value {
        let next = when::utc(next);
        let waiting = match read {
            Err(why) => return json!({ "why": why, "next": next }),
            Ok(waiting) => waiting.iter().filter(|w| w.new.any() || !w.awaited.is_empty()),
        };
        let projects = waiting.map(|w| {
            json!({
                "project": w.project,
                "acted": w.new.acted,
                "changed": w.new.changed,
                "texts": w.new.texts,
                "awaited": w.awaited.iter().map(|a| a.review).collect::<Vec<_>>(),
            })
        });
        json!({ "read": when::utc(self.now()), "projects": projects.collect::<Vec<_>>(), "next": next })
    }
}
