//! What the ticks of a wait said, for the wait that fails past [`STUCK`] to say it: each tick's
//! lines, landings and failures, then each event the store recorded since the wait began. A
//! flake under load then names its cause in its own message: one seen once in hundreds of
//! loaded runs cannot be caught again with a trace.

use std::future::Future;
use std::sync::Mutex;

use factorium::Tick;

use super::{STUCK, World};

/// The ticks a wait made, as each said, and where the store stood when it began.
pub struct Said {
    since: i64,
    ticks: Mutex<Vec<String>>,
}

impl World {
    /// A record of the ticks a wait is about to make.
    pub fn said(&self) -> Said {
        Said { since: self.last_seq(), ticks: Mutex::default() }
    }

    /// One tick, as the daemon ticks, noted in `said`.
    pub async fn tick_said(&self, said: &Said) -> Tick {
        let t = self.tick_starts().await;
        let json = |v: serde_json::Value| v.to_string();
        let line = format!(
            "tick at {} ms: lines {} failed {} landed {}",
            self.app_now(),
            json(serde_json::json!(t.lines)),
            json(serde_json::json!(t.failed)),
            json(serde_json::json!(t.landed))
        );
        said.ticks.lock().unwrap().push(line);
        t
    }

    /// What `said` noted, then each event the store recorded since its wait began.
    pub fn told(&self, said: &Said) -> String {
        let db = self.sql();
        let mut q = db.prepare("SELECT seq, stream, kind, data FROM events WHERE seq > ?1 ORDER BY seq").unwrap();
        let events = q.query_map([said.since], |r| {
            Ok(format!(
                "{} {} {} {}",
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?
            ))
        });
        let events: Vec<String> = events.unwrap().map(|e| e.unwrap()).collect();
        let ticks = said.ticks.lock().unwrap();
        format!("the ticks said:\n{}\nthe events since:\n{}", ticks.join("\n"), events.join("\n"))
    }

    /// What `comes` answers; past [`STUCK`] it fails, as `what` never came, saying what the ticks
    /// noted in `said` did and the events since.
    pub async fn bounded_said<T>(&self, what: &str, said: &Said, comes: impl Future<Output = T>) -> T {
        match tokio::time::timeout(STUCK, Box::pin(comes)).await {
            Ok(t) => t,
            Err(_) => panic!("{what} never came\n{}", self.told(said)),
        }
    }
}
