//! What the issue's state alone cannot say. Read each event's standing
//! once, keeping its place even when it changes nothing a follow reports.

use factum_core::{By, Uuid};

use super::{Asker, Author, IssueEvent, LANDED_AS, Status};
use crate::follow::{Course, End, Start};
use crate::notice::Outcome;

/// The watch's recorded principal, shared by the writer and the reader.
pub const WATCH: &str = "watch";

enum Principal {
    Watch,
    Session,
}

pub struct History {
    pub filed_at: i64,
    last: Outcome,
    asker: Asker,
    moments: Vec<Moment>,
}

struct Moment {
    id: Uuid,
    held: Option<Uuid>,
    answer: Option<String>,
    end: Option<End>,
}

impl History {
    pub fn read(events: impl Iterator<Item = Result<(Uuid, IssueEvent, i64, By), String>>) -> Result<Self, String> {
        let mut filed_at = None;
        let mut moments = Vec::with_capacity(events.size_hint().0);
        let (mut last, mut asker, mut held) = (Outcome::default(), Asker::Added, None);
        for e in events {
            let (id, event, at, by) = e?;
            filed_at.get_or_insert(at);
            let mut answer = None;
            let mut end = None;
            if let Some(s) = event.standing() {
                let (principal, by) = match by {
                    By::Principal(name) => match name.as_str() {
                        WATCH => (Principal::Watch, name),
                        _ => (Principal::Session, name),
                    },
                    system => (Principal::Session, format!("{system:?}")),
                };
                asker = match (&event, principal) {
                    (IssueEvent::IssueOpened { .. }, _) => Asker::Added,
                    (_, Principal::Watch) => Asker::Watch,
                    (_, Principal::Session) => Asker::Session,
                };
                last = Outcome { status: s.status, by, at, reason: s.reason };
                end = match last.status {
                    Status::Ready => None,
                    Status::WaitingForHuman => Some(End::Asks),
                    Status::Closed => {
                        held = None;
                        let reason = last.reason.as_deref().unwrap_or_default();
                        Some(
                            reason
                                .strip_prefix(LANDED_AS)
                                .map_or_else(|| End::Closed(reason.into()), |id| End::Landed(id.into())),
                        )
                    }
                };
            }
            match event {
                IssueEvent::IssueTaken { worker } => held = Some(worker),
                IssueEvent::IssueReleased => held = None,
                IssueEvent::IssueCommented { text, by: Author::Worker(_), .. } => answer = Some(text),
                _ => {}
            }
            moments.push(Moment { id, held, answer, end });
        }
        Ok(Self { filed_at: filed_at.ok_or("empty issue stream")?, last, asker, moments })
    }

    pub fn closed_at(&self) -> Option<i64> {
        (self.last.status == Status::Closed).then_some(self.last.at)
    }

    /// When the current wait began, and who left the issue waiting.
    pub fn asked(&self) -> Option<(i64, Asker)> {
        (self.last.status == Status::WaitingForHuman).then_some((self.last.at, self.asker))
    }

    /// What became of the ask, unless it is still the same wait.
    pub fn outcome(&self, since: i64) -> Option<&Outcome> {
        self.asked().is_none_or(|(at, _)| at != since).then_some(&self.last)
    }

    pub fn through(&self) -> Start {
        Start::Event(self.moments.last().expect("nonempty issue stream").id)
    }

    /// The worker already holding it counts. Only later comments and ends do.
    pub fn course(&self, after: Start) -> Result<Course, String> {
        let from = match after {
            Start::Event(id) => {
                self.moments.iter().rposition(|m| m.id == id).ok_or_else(|| format!("missing follow event {id}"))? + 1
            }
            Start::Count(n) => n.min(self.moments.len()),
        };
        let (before, later) = self.moments.split_at(from);
        let mut c = Course { taken: before.last().and_then(|m| m.held), ..Course::default() };
        for m in later {
            c.taken = c.taken.or(m.held);
            c.answer = c.answer.or_else(|| m.answer.clone());
            if let Some(end) = &m.end {
                c.end = Some(end.clone());
                break;
            }
        }
        Ok(c)
    }
}
