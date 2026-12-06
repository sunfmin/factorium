//! A move's pushes, beside the daemon's ticks: a landing stack's push of proving, a promotion's
//! of proving (a base moved outside factorium merged onto it) and of the base. Each waits on
//! origin, seconds on a slow network; the tick that decides one only starts it, and the tick that
//! finds it ended records what it answered. While a push of a checkout runs, no other move of its
//! kind starts there: its stack is not looked at, no promotion is carried ([`App::runs`]).

use factorium_domain::checkout::Checkout;
use factorium_domain::line::{self, RecordLanding};
use factorium_domain::stack::{LandStack, OfLayer, Push};
use factorium_domain::worker::{Status, Workers};
use factorium_host::Git;
use serde_json::{Value, json};

use super::{Did, Held, follow_base};
use crate::beside::{Task, Work};
use crate::life::End;
use crate::{Answer, App};

/// A push of `checkout` running beside the ticks, and what it pushes for.
pub(crate) struct Pushing {
    pub(crate) checkout: String,
    of: Pushed,
    pub(crate) end: Task<Result<(), String>>,
}

/// What a push is for.
enum Pushed {
    /// The landings of a stack.
    Stack(Push),
    /// A promotion, holding the checkout's promotion lock until it is recorded; `did`: what it
    /// answers once pushed.
    Promotion { promotion: line::Promotion, did: Value, _lock: Held },
}

impl Pushing {
    /// Whether it is a push of `checkout`'s stack.
    pub(crate) fn lands(&self, checkout: &str) -> bool {
        self.checkout == checkout && matches!(self.of, Pushed::Stack(_))
    }

    /// Whether it is a push of a promotion of `checkout`.
    pub(crate) fn promotes(&self, checkout: &str) -> bool {
        self.checkout == checkout && matches!(self.of, Pushed::Promotion { .. })
    }
}

/// Each `(sha, branch, requiring)` pushed to origin with `git` in turn, each push requiring the
/// tip it read; the first refused is why. Blocks: it borrows nothing of the app.
fn pushes(git: &Git, each: &[(String, String, String)]) -> Result<(), String> {
    each.iter().try_for_each(|(sha, branch, requiring)| git.push_requiring(sha, branch, Some(requiring)))
}

impl App {
    /// Starts `push` of `c`'s stack beside the ticks: proving pushed, in one push requiring the
    /// tip the stack's bottom merged onto, to the deepest landable layer's commit.
    pub(super) fn push_stack(&self, c: &Checkout, git: &Git, push: Push) {
        let (first, last) = (&push.layers[0], push.layers.last().expect("a layer lands"));
        let each = [(last.green.clone().expect("landable"), c.proving.clone(), first.on.clone())];
        let git = git.clone();
        let end = Task::blocking(move || pushes(&git, &each));
        self.beside_add(Work::Push(Pushing { checkout: c.name.clone(), of: Pushed::Stack(push), end }));
    }

    /// The push of a green `promotion` of `c`, started: `each` in turn, the base last. `did`: what
    /// it answers once pushed; `lock`: the checkout's promotion lock. The daemon's runs beside the
    /// ticks ([`App::promotions_pushed`]); by hand, it is waited for ([`App::promotion_pushed`]).
    pub(super) fn push_promotion(
        &self,
        c: &Checkout,
        promotion: line::Promotion,
        each: Vec<(String, String, String)>,
        (did, lock): (Value, Held),
    ) -> Pushing {
        let git = self.host.git(&c.path);
        let end = Task::blocking(move || pushes(&git, &each));
        Pushing { checkout: c.name.clone(), of: Pushed::Promotion { promotion, did, _lock: lock }, end }
    }

    /// The stack push of `c` that ended, recorded as it answered: what landed, or, refused, why
    /// it is retried; none ended, nothing. Whether one still runs. A push whose record fails is
    /// kept, pushed, for the next tick to record again first thing: before that tick's look at the
    /// workers, which would find a landed worker whose terminal was closed gone.
    pub(super) async fn stack_pushed(&self, c: &Checkout) -> Answer<(Vec<Value>, bool)> {
        let mut did = Vec::new();
        for Pushing { checkout, of, end } in self.beside_collect::<Pushing>(|p| p.lands(&c.name)) {
            let Pushed::Stack(push) = of else { continue };
            match end.result().await.unwrap_or_else(|e| Err(format!("its push panicked: {e}"))) {
                Ok(()) => match self.stack_landed(c, &push).await {
                    Ok(landed) => did.extend(landed),
                    Err(e) => {
                        let end = Task::spawn(std::future::ready(Ok(())));
                        self.beside_add(Work::Push(Pushing { checkout, of: Pushed::Stack(push), end }));
                        return Err(e);
                    }
                },
                Err(e) => {
                    self.unstack(&c.name, &push.refused).await?;
                    did.push(json!({ "stack": c.name, "retry": e }));
                }
            }
        }
        Ok((did, self.beside_any::<Pushing>(|p| p.lands(&c.name))))
    }

    /// Records `push` of `c`'s stack pushed: each of its layers landed and its worker ended. One
    /// whose worker ended already, recorded by a try whose record failed after, is let be: the
    /// tick's close of a landed worker's issue closes its issue.
    async fn stack_landed(&self, c: &Checkout, push: &Push) -> Answer<Vec<Value>> {
        let last = push.layers.last().expect("a layer lands");
        let pushed = last.green.clone().expect("landable");
        let mut did = Vec::new();
        for layer in &push.layers {
            if self.state::<Workers>(layer.worker).await?.status == Status::Ended {
                continue;
            }
            let commit = if layer.worker == last.worker { pushed.clone() } else { layer.merged.clone() };
            let urgent = self.went_ahead(c, layer).await?;
            let (checkout, number) = (c.name.clone(), layer.number);
            self.submit::<RecordLanding>(line::Landed { checkout, number, commit: commit.clone() }).await?;
            self.end_worker(layer.worker, End::Landed(commit.clone())).await?;
            let mut landed = json!({ "landed": format!("{}#{number}", c.name), "commit": commit });
            if let Some(went) = urgent {
                landed["urgent"] = went;
            }
            did.push(landed);
        }
        self.submit::<LandStack>(OfLayer { checkout: c.name.clone(), worker: last.worker }).await?;
        if let Some(then) = &push.then {
            self.unstack(&c.name, then).await?;
        }
        Ok(did)
    }

    /// Each promotion whose push ended beside the ticks, recorded as it answered
    /// ([`App::promotion_pushed`]).
    pub(super) async fn promotions_pushed(&self) -> Answer<Vec<Value>> {
        let mut did = Vec::new();
        for p in self.beside_collect::<Pushing>(|p| p.promotes(&p.checkout)) {
            did.extend(self.promotion_pushed(p).await?.ok());
        }
        Ok(did)
    }

    /// `p`, a promotion's push, recorded once it ended: promoted, its local base following; or,
    /// refused, why it is retried.
    pub(super) async fn promotion_pushed(&self, p: Pushing) -> Answer<Did> {
        let Pushing { checkout, of: Pushed::Promotion { promotion, did: mut promoted, _lock }, end } = p else {
            return Ok(Err("not a promotion's push".into()));
        };
        if let Err(e) = end.result().await.unwrap_or_else(|e| Err(format!("its push panicked: {e}"))) {
            return Ok(Ok(json!({ "promotion": checkout, "retry": e })));
        }
        let (c, tip) = (self.checkout(&checkout).await?, promotion.tip.clone());
        self.submit::<line::Promote>(promotion).await?;
        promoted["local"] = follow_base(&c, &self.host.git(&c.path), &tip).into();
        Ok(Ok(promoted))
    }

    /// Whether the push of a promotion of `checkout` runs beside the ticks, ended or not.
    pub(super) fn promotion_pushing(&self, checkout: &str) -> bool {
        self.beside_any::<Pushing>(|p| p.promotes(checkout))
    }
}
