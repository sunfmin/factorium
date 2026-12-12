//! What runs beside the daemon's ticks, kept in one place: each item registered as the kind of
//! work it is ([`Work`]), which says what a restart does about it ([`Restart`]). The questions
//! over all of them are answered here, once: may the daemon restart now
//! ([`App::restart_held`]), until every one has ended ([`App::held_ended`],
//! [`App::beside_ended`]), and collect what ended ([`App::beside_collect`]). What an item did is
//! read by its kind's own module.
//!
//! Not registered, as nothing of theirs ends in this process: an owner's chat turn runs in its
//! session, which outlives the daemon, and the next daemon reads its end from the store; the
//! Feishu listeners run for the daemon's life, a restart ends them and the next daemon starts
//! its own.

use std::future::Future;
use std::path::Path;

use tokio::sync::watch;
use tokio::task::{JoinError, JoinHandle};

use crate::App;

/// A task beside the ticks: what it answers once it ends, and its end, which can be waited on.
pub(crate) struct Task<T> {
    run: JoinHandle<T>,
    /// Closed once it ended: nothing is sent on it.
    ended: watch::Receiver<()>,
}

impl<T: Send + 'static> Task<T> {
    /// `f`, run on a thread of its own.
    pub(crate) fn blocking(f: impl FnOnce() -> T + Send + 'static) -> Self {
        let (done, ended) = watch::channel(());
        let run = tokio::task::spawn_blocking(move || {
            let _done = done;
            f()
        });
        Task { run, ended }
    }

    /// `f`, run on the runtime.
    pub(crate) fn spawn(f: impl Future<Output = T> + Send + 'static) -> Self {
        let (done, ended) = watch::channel(());
        let run = tokio::spawn(async move {
            let _done = done;
            f.await
        });
        Task { run, ended }
    }

    /// Its end, closed once it ended.
    pub(crate) fn end(&self) -> &watch::Receiver<()> {
        &self.ended
    }

    /// Whether it ended, though its handle may not show finished yet.
    pub(crate) fn is_ended(&self) -> bool {
        self.ended.has_changed().is_err()
    }

    /// What it answered, once it ended.
    pub(crate) async fn result(self) -> Result<T, JoinError> {
        self.run.await
    }
}

/// What a restart of the daemon does about an item beside the ticks: said per kind where it is
/// registered ([`Work::restart`]).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Restart {
    /// A restart ends it; the next daemon starts it again if it is still due.
    Ends,
    /// A restart waits until it ended, after any tick: else the next daemon would do it again.
    Ended,
    /// A restart waits until a tick collected what it did. After a failed tick it does not wait,
    /// as only a good tick collects: the restart ends it, and the next binary does it again.
    Collected,
}

/// A kind of work beside the ticks, as its own module keeps it.
pub(crate) trait Kind: Sized {
    fn of(w: Work) -> Option<Self>;
    fn peek(w: &Work) -> Option<&Self>;
}

/// Registers each kind: its variant of [`Work`], and where its module keeps its [`Task`].
macro_rules! kinds {
    ($($kind:ident($ty:ty) => |$k:ident| $task:expr),* $(,)?) => {
        /// An item beside the ticks, by its kind.
        pub(crate) enum Work {
            $($kind($ty),)*
        }

        $(
            impl Kind for $ty {
                fn of(w: Work) -> Option<Self> {
                    match w {
                        Work::$kind(k) => Some(k),
                        _ => None,
                    }
                }
                fn peek(w: &Work) -> Option<&Self> {
                    match w {
                        Work::$kind(k) => Some(k),
                        _ => None,
                    }
                }
            }
        )*

        impl Work {
            /// Its task's end.
            fn ended(&self) -> Option<&watch::Receiver<()>> {
                match self {
                    $(Work::$kind($k) => $task,)*
                }
            }
        }
    };
}

kinds! {
    Heavy(crate::heavy::Beside) => |b| Some(&b.0.run.ended),
    // A checkout's promotion or cut in flight, whatever its phase: [`crate::line::Flight`].
    Move(Box<crate::line::Flight>) => |f| f.ended(),
    Fetch(crate::line::Fetching) => |f| Some(&f.end.ended),
    StackMerge(crate::line::Merging) => |m| Some(&m.end.ended),
    StackPush(crate::line::StackPush) => |p| Some(&p.end.ended),
    Typing(crate::session::Typing) => |t| Some(&t.run.ended),
    Upgrade(crate::upgrade::Upgrading) => |u| Some(&u.0.ended),
    Repair(crate::probe::Repairing) => |r| Some(&r.1.ended),
    RoleCheck(crate::needs::RoleCheck) => |c| Some(&c.task.ended),
    Sending(crate::notices::Sending) => |s| Some(&s.run.ended),
    Missed(crate::answers::Missing) => |m| Some(&m.run.ended),
    Removing(crate::workdir::Removing) => |r| Some(&r.run.ended),
}

impl Work {
    /// What a restart does about it, by its kind.
    pub(crate) fn restart(&self) -> Restart {
        match self {
            // Messages typed at sessions: the next daemon would type them again.
            Work::Typing(_) => Restart::Ended,
            // The upgrade from the tap: its record keeps the next `upgrade_every` away, and what
            // it links is swapped to once recorded; ended halfway, brew may leave a keg half made.
            Work::Upgrade(_) => Restart::Collected,
            // A down resource's repair (a VM's restart): ended halfway, it may leave the VM half up.
            Work::Repair(_) => Restart::Ended,
            // The calls to Feishu: each records what came of it, and a send ended halfway is sent
            // again under its idempotency key, the same message; a tick logs what it did.
            Work::Sending(_) => Restart::Collected,
            // The listing of the owner's chat: what it found is handled once a pass collects it;
            // ended halfway, the next daemon lists again.
            Work::Missed(_) => Restart::Collected,
            // A move of a line ([`Work::moves_line`]): what it did moves the line once a tick reads it.
            _ if self.moves_line() => Restart::Collected,
            // Origin fetches can start afresh after a restart.
            // Idle work and a role's check give way to anything: the next daemon runs it again once due.
            // A work dir's removal too: the next daemon's sweep removes what it left.
            _ => Restart::Ends,
        }
    }

    /// Whether it is a move of a line: its steps, a cut's finish, a move's push, or a promotion's mutants listed.
    fn moves_line(&self) -> bool {
        match self {
            Work::Heavy(b) => b.1.landing().is_some(),
            Work::StackMerge(_) | Work::StackPush(_) => true,
            _ => Box::<crate::line::Flight>::peek(self).is_some(),
        }
    }

    /// What it is, as doctor names what holds a swap.
    fn what(&self) -> String {
        match self {
            Work::Heavy(b) => b.1.landing().map(|(c, n)| format!("the landing gate of {c}#{n}")).unwrap_or_default(),
            Work::Move(f) => f.what(),
            Work::StackMerge(m) => format!("the stacking of {}'s landings", m.checkout),
            Work::StackPush(p) => format!("the push of {}'s landings", p.checkout),
            Work::Typing(_) => "messages typed at sessions".into(),
            Work::Upgrade(_) => "the upgrade from the tap".into(),
            Work::Repair(r) => format!("the repair of {}", r.0),
            Work::Sending(_) => "the notices to the owner on Feishu".into(),
            Work::Missed(_) => "the listing of the owner's chat".into(),
            // A restart ends these: never named as what holds it.
            Work::Fetch(_) | Work::RoleCheck(_) | Work::Removing(_) => String::new(),
        }
    }

    fn is_ended(&self) -> bool {
        self.ended().is_none_or(|e| e.has_changed().is_err())
    }

    /// The work dir it runs in, which the sweep leaves.
    pub(crate) fn dir(&self) -> Option<&Path> {
        match self {
            Work::Heavy(b) => Some(b.1.dir()),
            Work::Removing(r) => r.dir.as_deref(),
            _ => Box::<crate::line::Flight>::peek(self)?.dir(),
        }
    }
}

impl App {
    /// Registers `w` beside the ticks.
    pub(crate) fn beside_add(&self, w: Work) {
        self.memory.lock().unwrap().beside.push(w);
    }

    /// Takes each item of kind `K` that `pick` picks, ended or not.
    pub(crate) fn beside_take<K: Kind>(&self, pick: impl Fn(&K) -> bool) -> Vec<K> {
        self.take_where(|w| K::peek(w).is_some_and(&pick))
    }

    /// Collects what ended: takes each item of kind `K` that `pick` picks, once it ended.
    pub(crate) fn beside_collect<K: Kind>(&self, pick: impl Fn(&K) -> bool) -> Vec<K> {
        self.take_where(|w| w.is_ended() && K::peek(w).is_some_and(&pick))
    }

    /// Whether an item of kind `K` that `pick` picks is kept beside the ticks, ended or not.
    pub(crate) fn beside_any<K: Kind>(&self, pick: impl Fn(&K) -> bool) -> bool {
        !self.beside_find::<K, _>(|k| pick(k).then_some(())).is_empty()
    }

    /// What `f` answers of each item of kind `K` it answers of.
    pub(crate) fn beside_find<K: Kind, R>(&self, f: impl Fn(&K) -> Option<R>) -> Vec<R> {
        self.memory.lock().unwrap().beside.iter().filter_map(|w| K::peek(w).and_then(&f)).collect()
    }

    /// Whether what runs beside the ticks holds a restart back now, as its kind's [`Restart`]
    /// says: after a `failed` tick, only what must end first.
    pub fn restart_held(&self, failed: bool) -> bool {
        !self.restart_holders(failed).is_empty()
    }

    /// What holds a restart back now ([`Self::restart_held`]), each named once, sorted.
    pub(crate) fn restart_holders(&self, failed: bool) -> Vec<String> {
        let m = self.memory.lock().unwrap();
        let holds = |w: &&Work| match w.restart() {
            Restart::Ends => false,
            Restart::Ended => !w.is_ended(),
            Restart::Collected => !failed,
        };
        let by: std::collections::BTreeSet<String> = m.beside.iter().filter(holds).map(Work::what).collect();
        by.into_iter().collect()
    }

    /// Whether a line moves beside the ticks: its steps, a cut's finish, a move's push, or a promotion's mutants
    /// listed, until the next pass over the lines reads it.
    pub fn moves_run(&self) -> bool {
        self.memory.lock().unwrap().beside.iter().any(Work::moves_line)
    }

    /// Until every item beside the ticks that a restart waits for has ended, as it runs now:
    /// the next tick collects what it did. A scenario waits on this, not on ticks in a loop.
    pub async fn held_ended(&self) {
        self.until_ended(|w| w.restart() != Restart::Ends).await
    }

    /// Until every item beside the ticks has ended, idle work too.
    pub async fn beside_ended(&self) {
        self.until_ended(|_| true).await
    }

    /// Until every item beside the ticks that `pick` picks has ended.
    pub(crate) async fn until_ended(&self, pick: impl Fn(&Work) -> bool) {
        let ended: Vec<_> = {
            let m = self.memory.lock().unwrap();
            m.beside.iter().filter(|w| pick(w)).filter_map(|w| w.ended().cloned()).collect()
        };
        wait_for(ended).await;
    }

    fn take_where<K: Kind>(&self, pick: impl Fn(&Work) -> bool) -> Vec<K> {
        self.memory.lock().unwrap().beside.extract_if(.., |w| pick(w)).filter_map(K::of).collect()
    }
}

/// Wait for the tasks in one snapshot without holding the app lock.
pub(crate) async fn wait_for(ended: impl IntoIterator<Item = watch::Receiver<()>>) {
    for mut ended in ended {
        // Nothing is sent on it: it answers once its sender is dropped.
        let _ = ended.changed().await;
    }
}
