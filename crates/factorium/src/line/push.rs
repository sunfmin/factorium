//! A move's pushes, beside the daemon's ticks: a landing stack's push of proving, a promotion's
//! of proving (a base moved outside factorium merged onto it) and of the base. Each waits on
//! origin, seconds on a slow network; the tick that decides one only starts it, and the tick that
//! finds it ended records what it answered. While a push of a checkout runs, no other move of its
//! kind starts there: its stack is not looked at, no promotion is carried ([`App::runs`]).

use factorium_domain::checkout::Checkout;
use factorium_domain::daemon::Failed;
use factorium_domain::heavy::Loads;
use factorium_domain::line::{self, RecordLanding};
use factorium_domain::stack::{LandStack, OfLayer, Push};
use factorium_domain::worker::{Status, Workers};
use factorium_host::Git;
use serde_json::{Value, json};

use super::{Did, follow_base};
use crate::beside::{Task, Work};
use crate::daemon::contained;
use crate::life::End;
use crate::{Answer, App, LineDir};

/// The push of `checkout`'s stack running beside the ticks, of what lands.
pub(crate) struct StackPush {
    pub(crate) checkout: String,
    push: Push,
    pub(crate) end: Task<Result<(), String>>,
}

/// The pushes of a green promotion running beside the ticks, its gate's `load` kept for what it
/// answers; its lock is its promotion's [`super::Ticket`], held until it is recorded.
pub(crate) struct PromotionPush {
    promotion: line::Promotion,
    load: Option<Loads>,
    pub(crate) end: Task<Result<(), String>>,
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
        self.beside_add(Work::StackPush(StackPush { checkout: c.name.clone(), push, end }));
    }

    /// The pushes of a green `promotion` of `c`, its gate's `load`, started: `each` in turn, the
    /// base last. The daemon's run beside the ticks ([`App::promotions_pushed`]); by hand, they are
    /// waited for ([`App::promotion_pushed`]).
    pub(super) fn push_promotion(
        &self,
        c: &Checkout,
        (promotion, load): (line::Promotion, Option<Loads>),
        each: Vec<(String, String, String)>,
    ) -> PromotionPush {
        let git = self.host.git(&c.path);
        let end = Task::blocking(move || pushes(&git, &each));
        PromotionPush { promotion, load, end }
    }

    /// The stack push of `c` that ended, recorded as it answered: what landed, or, refused, why
    /// it is retried; none ended, nothing. Whether one still runs. A push whose record fails is
    /// kept, pushed, for the next tick to record again first thing: before that tick's look at the
    /// workers, which would find a landed worker whose terminal was closed gone.
    pub(super) async fn stack_pushed(&self, c: &Checkout) -> Answer<(Vec<Value>, bool)> {
        let mut did = Vec::new();
        for StackPush { checkout, push, end } in self.beside_collect::<StackPush>(|p| p.checkout == c.name) {
            match end.result().await.unwrap_or_else(|e| Err(format!("its push panicked: {e}"))) {
                Ok(()) => match self.stack_landed(c, &push).await {
                    Ok(landed) => did.extend(landed),
                    Err(e) => {
                        let end = Task::spawn(std::future::ready(Ok(())));
                        self.beside_add(Work::StackPush(StackPush { checkout, push, end }));
                        return Err(e);
                    }
                },
                Err(e) => {
                    self.unstack(&c.name, &push.refused).await?;
                    did.push(json!({ "stack": c.name, "retry": e }));
                }
            }
        }
        Ok((did, self.beside_any::<StackPush>(|p| p.checkout == c.name)))
    }

    /// The tip a push of `checkout`'s stack that runs beside the ticks requires, while one runs:
    /// the last proving tip a tick recorded.
    pub(super) fn stack_pushing_from(&self, checkout: &str) -> Option<String> {
        self.beside_find::<StackPush, _>(|p| (p.checkout == checkout).then(|| p.push.layers[0].on.clone())).pop()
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

    /// Each promotion whose pushes ended beside the ticks, recorded as they answered
    /// ([`App::promotion_pushed`]); one whose record is refused is kept in `failed`. Adds what each did to `did`.
    pub(super) async fn promotions_pushed(&self, did: &mut Vec<Value>, failed: &mut Vec<Failed>) -> Answer<()> {
        // Each holds its ticket until it is recorded.
        for (_ticket, p) in self.pushes_ended() {
            let checkout = p.promotion.checkout.clone();
            let pushed = self.promotion_pushed(p).await;
            did.extend(contained(failed, LineDir::Promotion, &checkout, pushed)?.and_then(Did::ok));
        }
        Ok(())
    }

    /// `p`, a promotion's pushes, recorded once they ended: promoted, its local base following;
    /// or, refused, why it is retried.
    pub(super) async fn promotion_pushed(&self, p: PromotionPush) -> Answer<Did> {
        let PromotionPush { promotion, load, end } = p;
        let c = self.checkout(&promotion.checkout).await?;
        if let Err(e) = end.result().await.unwrap_or_else(|e| Err(format!("its push panicked: {e}"))) {
            return Ok(Ok(json!({ "promotion": c.name, "retry": e })));
        }
        let (tip, gated, merged) = (promotion.tip.clone(), promotion.gated.clone(), promotion.merged.clone());
        self.submit::<line::Promote>(promotion).await?;
        let local = follow_base(&c, &self.host.git(&c.path), &tip);
        Ok(Ok(
            json!({ "promoted": c.name, "tip": tip, "gated": gated, "merged": merged, "local": local, "load": load }),
        ))
    }
}
