//! A checkout's promotion and cut in flight, held in one place: per checkout and per kind of move
//! ([`Move`]), the one that runs, from its lock taken until it is recorded, with its [`Phase`],
//! since when, its lock ([`Ticket`]) and the task of its phase beside the ticks ([`Doing`]). The
//! tick asks it whether a move of a kind runs ([`App::runs`]); doctor reads the same from the
//! move's lock, which says its phase, from any process ([`in_flight`]). One move of each kind per
//! checkout, never one for the line: its landings are its stack's ([`super::stack`]) and go on
//! beside its promotion and its cut (docs/adr/0018-a-checkout-s-moves-run-apart.md).
//!
//! A phase's file keeps its git work and hands this its task. A new phase touches this module
//! (its [`Phase`], its variant of [`Doing`], and the end that collects it) and its phase's file
//! only: [`crate::beside`] registers every flight as one kind.

use std::os::unix::fs::FileExt;
use std::path::PathBuf;

use factorium_domain::line::{InFlight, Move};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::{CutFinishing, Listing, PromotionPush};
use crate::App;
use crate::beside::Work;
use crate::data::Data;
use crate::lock::{self, Taken};

/// Where a move in flight is ([`factorium_domain::line::InFlight`]'s `phase`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    /// Its heavy turn: a promotion's gate, a cut's steps.
    Gating,
    /// A promotion's mutants listed by slimfit ([`super::mutants`]).
    Listing,
    /// A green promotion's pushes ([`super::push`]).
    Pushing,
    /// A cut's tag, install and proof ([`super::cut`]).
    Finishing,
}

/// A promotion or a cut of a checkout that runs: its lock across processes, held until it is
/// recorded, which says who holds it and, once it is under way, its phase and since when. Dropped,
/// the lock is let go.
pub(crate) struct Ticket {
    checkout: String,
    mv: Move,
    holder: String,
    phase: Option<(Phase, i64)>,
    lock: std::fs::File,
}

/// What a move's lock says past its holder's line: its phase and since when.
#[derive(Serialize, Deserialize)]
struct Said {
    phase: Phase,
    since: i64,
}

impl Ticket {
    /// The move's phase from `now`, written in its lock; the same phase keeps its since.
    pub(crate) fn at(&mut self, phase: Phase, now: i64) {
        if self.phase.is_some_and(|(p, _)| p == phase) {
            return;
        }
        self.phase = Some((phase, now));
        let said = serde_json::to_string(&Said { phase, since: now }).unwrap_or_default();
        let _ = self
            .lock
            .set_len(0)
            .and_then(|()| self.lock.write_all_at(format!("{}\n{said}", self.holder).as_bytes(), 0));
    }
}

/// The lock a move `mv` of `checkout` holds while it runs.
fn lock_of(data: &Data, checkout: &str, mv: Move) -> PathBuf {
    match mv {
        Move::Promote => data.promotion_lock(checkout),
        Move::Cut => data.cut_lock(checkout),
    }
}

/// The name of a move of the kind `mv`, in the words of a refusal.
fn named(mv: Move) -> &'static str {
    match mv {
        Move::Promote => "promotion",
        Move::Cut => "cut",
    }
}

/// Takes the lock of a move `mv` of `checkout`, naming `holder` and this process; or, held by
/// another, why it does not run: who holds it.
pub(crate) fn take(data: &Data, checkout: &str, mv: Move, holder: &str) -> Result<Ticket, String> {
    let holder = format!("{holder}, pid {}", std::process::id());
    match lock::take(&lock_of(data, checkout, mv), &holder) {
        Ok(lock) => Ok(Ticket { checkout: checkout.into(), mv, holder, phase: None, lock }),
        Err(taken) => {
            let what = named(mv);
            let held = match taken {
                Taken::Held(held) => held.lines().next().unwrap_or_default().to_string(),
                Taken::Fails(e) => e,
            };
            let held = if held.is_empty() { format!("another {what}") } else { held };
            Err(format!("a {what} of {checkout} runs: {held}"))
        }
    }
}

/// Each move of `checkout` in flight, as its lock says, from any process: held, and under way.
pub(crate) fn in_flight(data: &Data, checkout: &str) -> Vec<InFlight> {
    let mut moving = Vec::new();
    for mv in [Move::Promote, Move::Cut] {
        let path = lock_of(data, checkout, mv);
        if !lock::held(&path) {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut lines = text.lines();
        let holder = lines.next().unwrap_or_default().to_string();
        if let Some(said) = lines.next().and_then(|l| serde_json::from_str::<Said>(l).ok()) {
            let phase = serde_json::to_value(said.phase).ok().and_then(|p| p.as_str().map(String::from));
            moving.push(InFlight { mv, phase: phase.unwrap_or_default(), since: said.since, holder });
        }
    }
    moving
}

/// What a move in flight does beside the ticks, by its phase.
pub(crate) enum Doing {
    /// Its heavy turn, which the heavy queue runs ([`crate::heavy::Beside`]): nothing of its own
    /// runs, so its end (closed at once) holds nothing back.
    Gating(watch::Receiver<()>),
    Listing(Listing),
    Pushing(PromotionPush),
    Finishing(CutFinishing),
}

impl Doing {
    /// Its heavy turn, the heavy queue's.
    pub(crate) fn gating() -> Doing {
        Doing::Gating(watch::channel(()).1)
    }

    fn phase(&self) -> Phase {
        match self {
            Doing::Gating(_) => Phase::Gating,
            Doing::Listing(_) => Phase::Listing,
            Doing::Pushing(_) => Phase::Pushing,
            Doing::Finishing(_) => Phase::Finishing,
        }
    }
}

/// A move in flight beside the ticks: its ticket, and what its phase runs.
pub(crate) struct Flight {
    ticket: Ticket,
    doing: Box<Doing>,
}

impl Flight {
    /// Its phase's end.
    pub(crate) fn ended(&self) -> &watch::Receiver<()> {
        match &*self.doing {
            Doing::Gating(ended) => ended,
            Doing::Listing(l) => l.said.end(),
            Doing::Pushing(p) => p.end.end(),
            Doing::Finishing(f) => f.end.end(),
        }
    }

    fn is_ended(&self) -> bool {
        self.ended().has_changed().is_err()
    }

    /// The work dir its phase runs in, which the sweep leaves.
    pub(crate) fn dir(&self) -> Option<&std::path::Path> {
        match &*self.doing {
            Doing::Listing(l) => Some(&l.dir),
            _ => None,
        }
    }

    fn of(&self, checkout: &str, mv: Move) -> bool {
        self.ticket.checkout == checkout && self.ticket.mv == mv
    }
}

impl App {
    /// Takes the lock of a move `mv` of `checkout` for `holder` ([`take`]).
    pub(crate) fn move_take(&self, checkout: &str, mv: Move, holder: &str) -> Result<Ticket, String> {
        take(&self.data(), checkout, mv, holder)
    }

    /// Hands the move of `ticket` to the ticks, as `doing` runs beside them.
    pub(crate) fn move_beside(&self, mut ticket: Ticket, doing: Doing) {
        ticket.at(doing.phase(), self.now());
        self.beside_add(Work::Move(Flight { ticket, doing: Box::new(doing) }));
    }

    /// Whether a move `mv` of `c` runs on, beside the ticks: any phase but a listing that ended,
    /// which the next promotion of the pass reads ([`App::move_listed`]). Moves of other kinds,
    /// and landings, go on beside it.
    pub(crate) fn runs(&self, checkout: &str, mv: Move) -> bool {
        let listed = |f: &Flight| matches!(*f.doing, Doing::Listing(_)) && f.is_ended();
        self.beside_any::<Flight>(|f| f.of(checkout, mv) && !listed(f))
    }

    /// The move `mv` of `checkout` whose heavy turn beside the ticks ended: its ticket, for its
    /// end to go on with.
    pub(crate) fn move_gated(&self, checkout: &str, mv: Move) -> Option<Ticket> {
        let gating = |f: &Flight| f.of(checkout, mv) && matches!(*f.doing, Doing::Gating(_));
        self.beside_take::<Flight>(gating).pop().map(|f| f.ticket)
    }

    /// The promotion of `checkout` whose mutants' listing ended: its ticket and the listing.
    pub(crate) fn move_listed(&self, checkout: &str) -> Option<(Ticket, Listing)> {
        let listed = |f: &Flight| f.of(checkout, Move::Promote) && matches!(*f.doing, Doing::Listing(_));
        let f = self.beside_collect::<Flight>(listed).pop()?;
        match *f.doing {
            Doing::Listing(l) => Some((f.ticket, l)),
            _ => None,
        }
    }

    /// The checkouts whose promotion's mutants' listing has ended.
    pub(crate) fn listings_ended(&self) -> Vec<String> {
        let ended =
            |f: &Flight| (matches!(*f.doing, Doing::Listing(_)) && f.is_ended()).then(|| f.ticket.checkout.clone());
        self.beside_find::<Flight, _>(ended)
    }

    /// Lets go each promotion of `ended` whose listing no promotion read: it is no longer due.
    /// The sweep removes its work dir.
    pub(crate) fn listings_unread(&self, ended: &[String]) {
        let unread = |f: &Flight| matches!(*f.doing, Doing::Listing(_)) && ended.contains(&f.ticket.checkout);
        self.beside_take::<Flight>(|f| unread(f) && f.is_ended());
    }

    /// Each promotion whose pushes ended beside the ticks: its ticket, and its pushes.
    pub(crate) fn pushes_ended(&self) -> Vec<(Ticket, PromotionPush)> {
        let pushing = |f: &Flight| matches!(*f.doing, Doing::Pushing(_));
        let ended = self.beside_collect::<Flight>(pushing).into_iter();
        ended.filter_map(|f| if let Doing::Pushing(p) = *f.doing { Some((f.ticket, p)) } else { None }).collect()
    }

    /// Each cut whose finish ended beside the ticks: its ticket, and its finish.
    pub(crate) fn finishes_ended(&self) -> Vec<(Ticket, CutFinishing)> {
        let finishing = |f: &Flight| matches!(*f.doing, Doing::Finishing(_));
        let ended = self.beside_collect::<Flight>(finishing).into_iter();
        ended.filter_map(|f| if let Doing::Finishing(e) = *f.doing { Some((f.ticket, e)) } else { None }).collect()
    }
}
