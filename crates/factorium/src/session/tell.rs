//! Words to a worker, carried by its watch episode, brief or session outbox.

use factorium_domain::issue::{Author, Issue};
use factorium_domain::outbox::{Outcome, Sender};
use factorium_domain::worker::{self as w, Route};
use factum::Uuid;
use serde_json::json;

use crate::life::{End, brief_head};
use crate::session::unbooked_in;
use crate::{Answer, App, Live, Refusal, Want};

impl App {
    /// `factorium watch restart`: sends a waiting worker back to work, told
    /// `text`; a worker whose session is gone ends, keeping its worktree, and
    /// its issue is started again. `now` as for `watch_tell`.
    pub async fn watch_restart(&self, worker: Uuid, text: &str, now: bool) -> Answer {
        self.restart(worker, Author::Watch, text, now).await
    }

    /// Sends a waiting worker back to work, told `text`, kept as `by`'s comment.
    pub(crate) async fn restart(&self, worker: Uuid, by: Author, text: &str, now: bool) -> Answer {
        let live = self.live(worker, Want::Any).await?;
        // What the owner said while it waited went to the watch, not to it: it goes with this line.
        let resume_first = live.wait.route(Sender::Comment) == Route::Watch;
        let heard: Vec<String> = if resume_first {
            self.issue(&live.started.checkout, live.started.number)
                .await?
                .heard_since(live.since)
                .map(|n| n.text.clone())
                .collect()
        } else {
            Vec::new()
        };
        let wk = self.state::<w::Workers>(worker).await?;
        let mut carried: Vec<Uuid> = wk.owed.iter().filter(|o| heard.contains(&o.text)).map(|o| o.id).collect();
        let Live { started: st, session, .. } = live;
        let from = if by == Author::Watch { Sender::Watch } else { Sender::Factorium };
        // Kept on its issue as it is typed: this line is its delivery.
        if by == Author::Watch {
            carried.extend(self.owe(worker, text, false).await?);
        }
        self.note(&st.checkout, st.number, by, text).await?;
        if self.gone(&session).map_err(|why| Refusal::new("backend", why))? {
            self.end_worker(worker, End::because("restarted: its session was gone", true)).await?;
            let issue = format!("{}#{}", st.checkout, st.number);
            return Ok(json!({ "worker": worker, "ended": true, "issue": issue }));
        }
        let heard = match heard.as_slice() {
            [] => String::new(),
            said => {
                let said: Vec<String> = said.iter().map(|t| format!("\"{t}\"")).collect();
                format!(" Comments on your issue while you waited: {}.", said.join(" / "))
            }
        };
        let line = format!("{text}{heard} Then go on, and run `factorium worker done` when the work is committed.");
        // Set working before its line is typed, so it is when it acts on it; one
        // parked on its engine's limit reads nothing before the reset, unless
        // it is at that limit no more.
        let over = wk.parked_on().is_some_and(|l| !self.at_limit(&session, l));
        let unbooked = if over { self.lift(&wk) } else { None };
        let resume_first = resume_first || over;
        if resume_first {
            self.submit::<w::Resume>(w::Of { worker }).await?;
        }
        // A brief never handed goes first: the word is about its work.
        let delivery = self.tell_owed(&session, from, &line, carried, now).await.and_then(crate::session::heard);
        // Not typed: it waits for the watch again, as it did.
        if let (Err(r), true) = (&delivery, resume_first) {
            self.submit::<w::Wait>(w::Because { worker, why: format!("its restart was not typed: {r}") }).await?;
        }
        let delivery = delivery?;
        // Missed, the outbox sent it back to the watch ([`Message::lost`]).
        if let Outcome::Missed { why } = &delivery {
            return Ok(json!({ "worker": worker, "resumed": false, "delivery": delivery.word(), "missed": why }));
        }
        // Its engine is at its limit, and nothing was typed: parked on it, it
        // stays so and the reset sends it back; set working, the next look sees
        // the limit and parks it.
        if let Outcome::Held { until, .. } = &delivery {
            return Ok(
                json!({ "worker": worker, "resumed": false, "delivery": delivery.word(), "until": until, "missed": delivery.why() }),
            );
        }
        self.submit::<w::Resume>(w::Of { worker }).await?;
        Ok(unbooked_in(json!({ "worker": worker, "resumed": true, "delivery": delivery.word() }), unbooked))
    }

    /// `factorium watch tell`: types a line at a worker's session; answers
    /// whether it started a turn (`submitted`) or waits behind the running
    /// one (`queued`). `now`: first stops the running turn. To a worker that
    /// waits for the watch it is [`App::watch_restart`]: it ends the wait.
    pub async fn watch_tell(&self, worker: Uuid, text: &str, now: bool) -> Answer {
        let Live { started: st, session, wait, .. } = self.live(worker, Want::Any).await?;
        if wait.suspended() {
            return self.restart(worker, Author::Watch, text, now).await;
        }
        // Kept on its issue as it is typed: this line is its delivery.
        let owed = self.owe(worker, text, false).await?;
        self.note(&st.checkout, st.number, Author::Watch, text).await?;
        let carried = owed.into_iter().collect();
        let delivery =
            self.tell_owed(&session, Sender::Watch, text, carried, now).await.and_then(crate::session::heard)?;
        Ok(json!({ "worker": worker, "told": text, "delivery": delivery.word(), "missed": delivery.why() }))
    }

    /// A comment on a worker's issue, owed to it as `id`, passed to the
    /// worker exactly once: not here if `worker done` showed it already
    /// (`shown`), or if it was owed as the worker started, which its start
    /// passes on (`starting`).
    /// Waiting for the watch, it is not typed at: its watch episode reads
    /// the comment from the issue (`Issue::heard_since`), and the line that
    /// sends it back carries it ([`App::restart`]); parked on its
    /// engine's limit, it is held, typed once the limit resets. Else it goes
    /// through its session's outbox: into its brief while that is still to be typed, or typed behind any running
    /// turn. Answers how (`submitted`, `queued`, `brief`, `held`, `missed`, `watch`,
    /// or `none`), and why it did not reach the worker; the issue
    /// keeps the comment for the next brief either way.
    pub(crate) async fn pass_comment(&self, worker: Uuid, id: Uuid) -> Answer<(&'static str, Option<String>)> {
        let owed = self.state::<w::Workers>(worker).await?.owed.into_iter().find(|o| o.id == id);
        let text = match owed {
            None => return Ok(("shown", None)),
            Some(o) if o.early => return Ok(("starting", None)),
            Some(o) => o.text,
        };
        let Some(live) = self.live_or_none(worker, Want::Any).await? else { return Ok(("none", None)) };
        // Parked on its engine's limit, it is held and typed at the reset.
        if live.wait.route(Sender::Comment) == Route::Watch {
            return Ok(("watch", None));
        }
        let d = self.tell_owed(&live.session, Sender::Comment, &text, vec![id], false).await?;
        Ok((d.word(), d.why().map(str::to_string)))
    }

    /// An edit of a worker's issue, from `was` to `is`, reaching the
    /// worker: the head of its brief (title and body) is rewritten to the
    /// issue as it is now, so the brief never shows an old body as current;
    /// a body changed is then told to it as a comment is
    /// ([`App::pass_comment`]), pointing at its brief. Answers how, as
    /// `pass_comment` does (`brief`: a waiting worker's brief was
    /// rewritten, and it is not typed at), when the body changed.
    pub(crate) async fn pass_edit(
        &self,
        worker: Uuid,
        was: &Issue,
        is: &Issue,
    ) -> Answer<Option<(&'static str, Option<String>)>> {
        let (old, new) = (brief_head(was), brief_head(is));
        if old == new {
            return Ok(None);
        }
        let Some(live) = self.live_or_none(worker, Want::Any).await? else { return Ok(None) };
        let brief = &live.started.brief;
        let rewritten =
            std::fs::read_to_string(brief).map_err(|e| e.to_string()).and_then(|b| match b.strip_prefix(&old) {
                Some(rest) => std::fs::write(brief, format!("{new}{rest}")).map_err(|e| e.to_string()),
                None => Err("it does not open with the body it holds".into()),
            });
        if was.body == is.body {
            return Ok(None);
        }
        if let Err(why) = rewritten {
            return Ok(Some(("none", Some(format!("its brief {brief}: {why}")))));
        }
        if live.wait.route(Sender::Body) == Route::Brief {
            return Ok(Some(("brief", None)));
        }
        let text = format!(
            "the owner edited your issue's body; your brief {brief} now holds it as it is. Read it again and go by it, not by the body you started from."
        );
        let d = self.tell(&live.session, Sender::Body, &text, false).await?;
        Ok(Some((d.word(), d.why().map(str::to_string))))
    }
}
