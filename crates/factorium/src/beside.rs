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
    /// A swap leaves it running, and the next binary takes it over; a stop ends it.
    Outlives,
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
                    if let Work::$kind(k) = w { Some(k) } else { None }
                }
                fn peek(w: &Work) -> Option<&Self> {
                    if let Work::$kind(k) = w { Some(k) } else { None }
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
    Heavy(crate::heavy::Beside) => |b| Some(b.0.steps.end()),
    // A checkout's promotion or cut in flight, whatever its phase: [`crate::line::Flight`].
    Move(Box<crate::line::Flight>) => |f| f.ended(),
    ReadBack(crate::line::ReadingBack) => |r| Some(&r.end.ended),
    // Idle work before its run: [`crate::idle::Preparing`].
    Idle(crate::idle::Preparing) => |p| Some(&p.run.ended),
    Fetch(crate::line::Fetching) => |f| Some(&f.end.ended),
    StackMerge(crate::line::Merging) => |m| Some(&m.end.ended),
    StackPush(crate::line::StackPush) => |p| Some(&p.end.ended),
    Typing(crate::session::Typing) => |t| Some(&t.run.ended),
    Upgrade(crate::swap::Upgrading) => |u| Some(&u.0.ended),
    GlobalSync(crate::needs::GlobalSyncing) => |s| Some(&s.0.ended),
    Repair(crate::needs::Repairing) => |r| Some(&r.1.ended),
    RoleCheck(crate::needs::RoleCheck) => |c| Some(&c.task.ended),
    GateCheck(crate::needs::GateCheck) => |c| Some(&c.task.ended),
    Sending(crate::notices::Sending) => |s| Some(&s.run.ended),
    Missed(crate::answers::Missing) => |m| Some(&m.run.ended),
    // A worker's start until its worktree is made: [`crate::life::Starting`].
    Start(Box<crate::life::Starting>) => |s| Some(&s.run.ended),
    Discard(crate::kept::Discarding) => |d| Some(&d.run.ended),
    Removing(crate::workdir::Removing) => |r| Some(&r.run.ended),
    Processes(crate::load::Scan) => |s| Some(&s.0.ended),
    AccountsRead(crate::accounts::Reads) => |r| Some(&r.0.ended),
}

impl Work {
    /// What a restart does about it, by its kind.
    pub(crate) fn restart(&self) -> Restart {
        match self {
            // A partial delivery would type twice, and a repair could leave a VM half up.
            Work::Typing(_) | Work::Repair(_) => Restart::Ended,
            // The scan can start afresh. A discard must release its claim before an exec as the same pid.
            Work::Discard(d) if d.writing => Restart::Ended,
            // A tick records an upgrade or global sync retry before swapping, logs idempotent
            // sends, handles the owner's missed messages and moves the line on what a gate or push did.
            Work::Upgrade(_) | Work::GlobalSync(_) | Work::Sending(_) | Work::Missed(_) => Restart::Collected,
            // Ended by a restart, what it wrote of a large worktree would be written again.
            Work::Start(_) => Restart::Collected,
            // Its wait for a release uses nothing of the host, and may last as long as a remote queue.
            Work::Move(f) if f.outlives() => Restart::Outlives,
            _ if self.moves_line() => Restart::Collected,
            // Fetches, idle work, role and gate needs' checks, the work dir sweep and the accounts'
            // readings can all start afresh.
            _ => Restart::Ends,
        }
    }

    fn holds_restart(&self, failed: bool) -> bool {
        match self.restart() {
            Restart::Ends | Restart::Outlives => false,
            Restart::Ended => !self.is_ended(),
            Restart::Collected => !failed,
        }
    }

    /// Whether it is a move of a line: its steps, a cut's finish, a move's push, or a promotion's mutants listed.
    fn moves_line(&self) -> bool {
        match self {
            Work::Heavy(b) => b.1.landing().is_some(),
            Work::Move(_) | Work::StackMerge(_) | Work::StackPush(_) => true,
            Work::ReadBack(r) => !r.end.is_ended() || r.stands.load(std::sync::atomic::Ordering::Acquire),
            _ => false,
        }
    }

    /// What it is, as doctor names what holds a swap.
    fn what(&self) -> String {
        match self {
            Work::Heavy(b) => b.1.landing().map(|(c, n)| format!("the landing gate of {c}#{n}")).unwrap_or_default(),
            Work::Move(f) => f.what(),
            Work::ReadBack(r) => format!("the cut of {}", r.record.checkout),
            Work::StackMerge(m) => format!("the stacking of {}'s landings", m.checkout),
            Work::StackPush(p) => format!("the push of {}'s landings", p.checkout),
            Work::Typing(_) => "messages typed at sessions".into(),
            Work::Discard(_) => "discarding empty orphaned worktrees".into(),
            Work::Start(s) => format!("the start of {}", s.issue()),
            Work::Upgrade(_) => "the upgrade from the tap".into(),
            Work::GlobalSync(_) => "the global rolesmith sync".into(),
            Work::Repair(r) => format!("the repair of {}", r.0),
            Work::Sending(_) => "the notices to the owner on Feishu".into(),
            Work::Missed(_) => "the listing of the owner's chat".into(),
            // A restart ends these: never named as what holds it.
            _ => String::new(),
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
            Work::Move(f) => f.dir(),
            Work::Idle(p) => p.dir.as_deref(),
            _ => None,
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
        self.memory.lock().unwrap().beside.iter().any(|w| K::peek(w).is_some_and(&pick))
    }

    /// What `f` answers of each item of kind `K` it answers of.
    pub(crate) fn beside_find<K: Kind, R>(&self, f: impl Fn(&K) -> Option<R>) -> Vec<R> {
        self.memory.lock().unwrap().beside.iter().filter_map(|w| K::peek(w).and_then(&f)).collect()
    }

    /// Whether what runs beside the ticks holds a restart back now, as its kind's [`Restart`]
    /// says: after a `failed` tick, only what must end first.
    pub fn restart_held(&self, failed: bool) -> bool {
        self.memory.lock().unwrap().beside.iter().any(|w| w.holds_restart(failed))
    }

    /// What holds a restart back now ([`Self::restart_held`]), each named once, sorted.
    pub(crate) fn restart_holders(&self) -> Vec<String> {
        let m = self.memory.lock().unwrap();
        let by: std::collections::BTreeSet<_> =
            m.beside.iter().filter(|w| w.holds_restart(false)).map(Work::what).collect();
        by.into_iter().collect()
    }

    /// Whether a cut whose steps may wait on a remote runner holds a restart
    /// ([`crate::line::Flight::may_wait_remotely`]).
    pub(crate) fn remote_cut_holds(&self) -> bool {
        self.beside_any::<Box<crate::line::Flight>>(|f| f.may_wait_remotely())
    }

    /// Whether a line moves beside the ticks: its steps, a cut's finish, a move's push, or a promotion's mutants
    /// listed, until the next pass over the lines reads it.
    pub fn moves_run(&self) -> bool {
        self.memory.lock().unwrap().beside.iter().any(Work::moves_line)
    }

    /// Until every item beside the ticks that a restart does not end has ended, as it runs now:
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
