//! What changed: factum's log read from a cursor on, each event one change
//! (agent-cli's `help database`, a store that is an append-only log). The
//! log is the one record of what changed: nothing is kept beside it for
//! this, and it is never pruned, so no cursor expires.

pub use factum_core::Position;
use factum_core::{Aggregate, Event, Uuid};
use serde_json::{Map, Value, json};

use crate::notice::{Key, NoticeLog};
use crate::{checkout_id, idle, line_id, stack, when};

/// How many changes an answer holds unless `--limit` says.
pub const PAGE: usize = 100;

/// The cursor of `p`: opaque to a caller, who passes it back as it is.
pub fn cursor(p: Position) -> String {
    format!("{}.{}", p.0, p.1)
}

/// The position `cursor` names, or why it names none: it is no cursor
/// this factorium handed out.
pub fn position(cursor: &str) -> Result<Position, String> {
    let read = |s: &str| s.parse::<u64>().ok().filter(|_| s.bytes().all(|b| b.is_ascii_digit()));
    match cursor.split_once('.').map(|(a, b)| (read(a), read(b))) {
        Some((Some(a), Some(b))) => Ok(Position(a, b)),
        _ => Err(format!(
            "`{cursor}` is no cursor factorium handed out: pass back, as it is, the `cursor` a `changes` \
             answer or a read gave; `factorium changes --limit 0` answers the log's current one"
        )),
    }
}

/// The change `e` is: its `cursor`, `at` (ms) and `utc`, `kind` (its
/// stream's aggregate), `id` (the stream's), `event` (its type) and
/// `data` as recorded, with `names`, what factorium's answers name the
/// thing by (an issue's `checkout` and `number`), beside them.
pub fn change(e: &Event, names: &Map<String, Value>) -> Value {
    let mut c = json!({
        "cursor": cursor(e.position),
        "at": e.meta.now.0,
        "utc": when::utc(e.meta.now.0),
        "kind": e.stream.aggregate,
        "id": e.stream.id,
        "event": e.kind,
        "data": e.data,
    });
    // The briefing is private to the sender. Its key alone is enough
    // to follow submission, failure and delivery across restarts.
    if e.stream.aggregate == NoticeLog::NAME
        && matches!(c["data"]["key"].as_str().and_then(Key::original), Some(Key::Moontractor(_)))
    {
        c["data"] = json!({"key": c["data"]["key"]});
    }
    for (k, v) in names {
        c[k] = v.clone();
    }
    c
}

/// The ids of the streams a checkout named `name` has of its own (its
/// checkout, line, stack and idle work): a change to any names `checkout`.
pub fn of_checkout(name: &str) -> [Uuid; 4] {
    [checkout_id(name), line_id(name), stack::stack_id(name), idle::idle_id(name)]
}
