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
use std::path::{Path, PathBuf};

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

    /// Whether it ended, though its handle may not show finished yet.
    pub(crate) fn is_ended(&self) -> bool {
        self.run.is_finished() || self.ended.has_changed().is_err()
    }

    fn signal(&self) -> watch::Receiver<()> {
        self.ended.clone()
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

/// A kind of work beside the ticks, as its own module keeps it: its task, and the work dir it
/// runs in, which the sweep leaves.
pub(crate) trait Kind: Sized {
    fn ended(&self) -> watch::Receiver<()>;
    fn is_ended(&self) -> bool;
    fn dir(&self) -> Option<&Path>;
    fn of(w: Work) -> Option<Self>;
    fn peek(w: &Work) -> Option<&Self>;
}

/// Registers each kind: its variant of [`Work`], and how its module reads its [`Task`] and dir.
macro_rules! kinds {
    ($($kind:ident($ty:ty) { task: |$k:ident| $task:expr, dir: |$d:ident| $dir:expr }),* $(,)?) => {
        /// An item beside the ticks, by its kind.
        pub(crate) enum Work {
            $($kind($ty),)*
        }

        $(
            impl Kind for $ty {
                fn ended(&self) -> watch::Receiver<()> {
                    let $k = self;
                    $task.signal()
                }
                fn is_ended(&self) -> bool {
                    let $k = self;
                    $task.is_ended()
                }
                fn dir(&self) -> Option<&Path> {
                    let $d = self;
                    $dir
                }
                fn of(w: Work) -> Option<Self> {
                    match w {
                        Work::$kind(k) => Some(k),
                        #[allow(unreachable_patterns)]
                        _ => None,
                    }
                }
                fn peek(w: &Work) -> Option<&Self> {
                    match w {
                        Work::$kind(k) => Some(k),
                        #[allow(unreachable_patterns)]
                        _ => None,
                    }
                }
            }

            impl From<$ty> for Work {
                fn from(k: $ty) -> Work {
                    Work::$kind(k)
                }
            }
        )*

        impl Work {
            fn ended(&self) -> watch::Receiver<()> {
                match self {
                    $(Work::$kind(k) => k.ended(),)*
                }
            }
            fn is_ended(&self) -> bool {
                match self {
                    $(Work::$kind(k) => k.is_ended(),)*
                }
            }
            fn dir(&self) -> Option<&Path> {
                match self {
                    $(Work::$kind(k) => Kind::dir(k),)*
                }
            }
        }
    };
}

kinds! {
    Heavy(crate::heavy::Beside) { task: |b| b.task(), dir: |b| Some(b.dir()) },
    Proof(crate::line::Proving) { task: |p| p.task(), dir: |_p| None },
    Listing(crate::line::Listing) { task: |l| l.task(), dir: |l| Some(l.dir.as_path()) },
    Typing(crate::session::Typing) { task: |t| t.task(), dir: |_t| None },
    Upgrade(crate::upgrade::Upgrading) { task: |u| &u.0, dir: |_u| None },
}

impl Work {
    /// What a restart does about it, by its kind.
    pub(crate) fn restart(&self) -> Restart {
        match self {
            // Idle work gives way to anything: the next daemon runs it again once due.
            Work::Heavy(b) if !b.moves_line() => Restart::Ends,
            // A line move's steps, a cut's proof and a promotion's mutants listed: what each did
            // moves the line once a tick reads it.
            Work::Heavy(_) | Work::Proof(_) | Work::Listing(_) => Restart::Collected,
            // Messages typed at sessions: the next daemon would type them again.
            Work::Typing(_) => Restart::Ended,
            // The upgrade from the tap: its record keeps the next `upgrade_every` away, and what
            // it links is swapped to once recorded; ended halfway, brew may leave a keg half made.
            Work::Upgrade(_) => Restart::Collected,
        }
    }

    /// Whether it is a move of a line: its steps, a cut's proof, or a promotion's mutants listed.
    fn moves_line(&self) -> bool {
        match self {
            Work::Heavy(b) => b.moves_line(),
            Work::Proof(_) | Work::Listing(_) => true,
            Work::Typing(_) | Work::Upgrade(_) => false,
        }
    }
}

impl App {
    /// Registers `w` beside the ticks.
    pub(crate) fn beside_add(&self, w: impl Into<Work>) {
        self.memory.lock().unwrap().beside.push(w.into());
    }

    /// Takes each item of kind `K` that `pick` picks, ended or not.
    pub(crate) fn beside_take<K: Kind>(&self, pick: impl Fn(&K) -> bool) -> Vec<K> {
        self.take_where(|w| K::peek(w).is_some_and(&pick))
    }

    /// Collects what ended: takes each item of kind `K` that `pick` picks, once it ended.
    pub(crate) fn beside_collect<K: Kind>(&self, pick: impl Fn(&K) -> bool) -> Vec<K> {
        self.take_where(|w| K::peek(w).is_some_and(|k| k.is_ended() && pick(k)))
    }

    /// Whether an item of kind `K` that `pick` picks is kept beside the ticks, ended or not.
    pub(crate) fn beside_any<K: Kind>(&self, pick: impl Fn(&K) -> bool) -> bool {
        self.memory.lock().unwrap().beside.iter().any(|w| K::peek(w).is_some_and(&pick))
    }

    /// What `f` answers of each item of kind `K` it answers of.
    pub(crate) fn beside_find<K: Kind, R>(&self, f: impl Fn(&K) -> Option<R>) -> Vec<R> {
        self.memory.lock().unwrap().beside.iter().filter_map(|w| K::peek(w).and_then(&f)).collect()
    }

    /// The work dirs what runs beside the ticks runs in: the sweep leaves them.
    pub(crate) fn beside_dirs(&self) -> Vec<PathBuf> {
        self.memory.lock().unwrap().beside.iter().filter_map(|w| w.dir().map(Path::to_path_buf)).collect()
    }

    /// Whether what runs beside the ticks holds a restart back now, as its kind's [`Restart`]
    /// says: after a `failed` tick, only what must end first.
    pub fn restart_held(&self, failed: bool) -> bool {
        self.memory.lock().unwrap().beside.iter().any(|w| match w.restart() {
            Restart::Ends => false,
            Restart::Ended => !w.is_ended(),
            Restart::Collected => !failed,
        })
    }

    /// Whether a line moves beside the ticks: its steps, a cut's proof, or a promotion's mutants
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

    /// Until every item of kind `K` that `pick` picks has ended.
    pub(crate) async fn beside_until<K: Kind>(&self, pick: impl Fn(&K) -> bool) {
        self.until_ended(|w| K::peek(w).is_some_and(&pick)).await
    }

    /// Until the daemon may exit: every item a restart waits for to end has.
    pub(crate) async fn exit_ended(&self) {
        self.until_ended(|w| w.restart() == Restart::Ended).await
    }

    async fn until_ended(&self, pick: impl Fn(&Work) -> bool) {
        let ended: Vec<_> = self.memory.lock().unwrap().beside.iter().filter(|w| pick(w)).map(Work::ended).collect();
        for mut ended in ended {
            // Nothing is sent on it: it answers once its sender is dropped.
            let _ = ended.changed().await;
        }
    }

    fn take_where<K: Kind>(&self, pick: impl Fn(&Work) -> bool) -> Vec<K> {
        let mut m = self.memory.lock().unwrap();
        let (taken, kept): (Vec<Work>, Vec<Work>) = std::mem::take(&mut m.beside).into_iter().partition(|w| pick(w));
        m.beside = kept;
        taken.into_iter().filter_map(|w| K::of(w)).collect()
    }
}
