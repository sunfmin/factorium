//! Moon Tractor's two owner notices. The original items stay under their
//! key even when every item was covered. An exact card reference is a
//! claim checked at acceptance, never reinterpreted on a retry.

use super::{Key, Notice, NoticeEvent, NoticeLog, Notices, notices_id};
use crate::{command, no, when};
use serde::{Deserialize, Serialize};

pub const INPUT_BYTES: usize = 16384;
pub const TEXT_BYTES: usize = 4096;
pub const ITEMS: usize = 20;
pub const ID_BYTES: usize = 64;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Briefing {
    Digest { date: String, changes: Vec<Change> },
    Alert { id: String, reason: Reason, text: String, card: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    text: String,
    card: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reason {
    Action,
    Imminent,
    Requested,
}

impl Briefing {
    pub fn key(&self) -> String {
        match self {
            Self::Digest { date, .. } => format!("digest:{date}"),
            Self::Alert { id, .. } => format!("alert:{id}"),
        }
    }

    fn items(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        let (items, alert) = match self {
            Self::Digest { changes, .. } => (changes.as_slice(), None),
            Self::Alert { text, card, .. } => (&[][..], Some((text.as_str(), card.as_deref()))),
        };
        items.iter().map(|c| (c.text.as_str(), c.card.as_deref())).chain(alert)
    }

    pub fn uncovered(&self) -> impl Iterator<Item = &str> {
        self.items().filter_map(|(text, card)| card.is_none().then_some(text))
    }

    fn valid(&self, log: &Notices) -> bool {
        (1..=ITEMS).contains(&self.items().count())
            && self.items().map(|(text, _)| text.len()).sum::<usize>() <= TEXT_BYTES
            && self.items().all(|(text, card)| {
                !text.trim().is_empty()
                    && !text.chars().any(|c| c.is_control() && c != '\n')
                    && card.is_none_or(|name| {
                        let Some(key) = Key::original(name) else { return false };
                        matches!(key, Key::Ask { .. } | Key::GoalDone { .. } | Key::GoalStuck { .. })
                            && key.to_string() == name
                            && log.knows(&key)
                    })
            })
    }
}

pub fn valid_key(name: &str) -> bool {
    match name.split_once(':') {
        Some(("digest", d)) => d.len() == 10 && d.parse::<jiff::civil::Date>().is_ok_and(|date| date.to_string() == d),
        Some(("alert", id)) => {
            (1..=ID_BYTES).contains(&id.len())
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        }
        _ => false,
    }
}

impl Notices {
    pub fn receipt(&self, name: &str) -> &'static str {
        let key = Key::Moontractor(name.to_string());
        if self.sent.contains_key(&key) {
            return "delivered";
        }
        match self.queued.get(&key) {
            Some(n) if n.covered() => "covered",
            Some(_) => "queued",
            None => "unknown",
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Submit {
    pub briefing: Briefing,
    pub offset: i64,
}

command!(QueueBriefing, "notice.moontractor", NoticeLog, Submit, |_p| notices_id(), |s, p, now| {
    let b = &p.briefing;
    let name = b.key();
    let key = Key::Moontractor(name.clone());
    if let Some(Notice::Moontractor(first)) = s.queued.get(&key) {
        if first != b {
            return no(
                "moontractor_conflict",
                "key already used with different content; retry the original submission",
            );
        }
        return Ok(vec![]);
    }
    if let Briefing::Digest { date, .. } = b
        && date != &when::local(now.0, p.offset)[..10]
    {
        return no("bad_briefing", "a new digest needs today's local date as YYYY-MM-DD");
    }
    if !valid_key(&name) || !b.valid(s) {
        return no(
            "bad_briefing",
            "check the id, changes, plain text and existing card keys in moontractor submit --help",
        );
    }
    Ok(vec![NoticeEvent::Queued { key, notice: Notice::Moontractor(b.clone()) }])
});
