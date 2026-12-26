//! Each aggregate's snapshot `code()` pinned beside its State's shape
//! (ADR 0025): a snapshot kept by one version of an
//! aggregate's code is read by the next, or ignored because its `code()`
//! changed. Each pin, `snapshot_codes/<NAME>.json`, holds the code and a
//! snapshot's state that code keeps, with every collection holding one entry
//! and every optional value given, so a field changed anywhere in it is seen.

use std::path::{Path, PathBuf};

use factorium_domain::{
    checkout, daemon, decided, declared, goal, heavy, idle, issue, kit, line, notice, outbox, owner_chat, settings,
    stack, tmp, watch, worker,
};
use factum::Aggregate;
use serde_json::{Value, json};

fn pins() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/scenarios/snapshot_codes")
}

/// How to mend a pin whose aggregate changed its State's shape.
const MEND: &str = "a snapshot kept before this change no longer reads as it was kept: \
    bump the aggregate's `code()`, so such a snapshot is folded again, and write the pin's \"code\" \
    and \"state\" as the new code keeps it; only where every snapshot kept before reads right \
    (a serde alias, or a default right for each), keep the code and write the pin's \"state\" alone";

/// What is wrong with `A`'s pin, if anything.
fn misfit<A: Aggregate>() -> Option<String> {
    let (name, code) = (A::NAME, A::code());
    let file = pins().join(format!("{name}.json"));
    let Ok(text) = std::fs::read_to_string(&file) else {
        let pin = json!({ "code": code, "state": serde_json::to_value(A::State::default()).unwrap() });
        return Some(format!("{name}: no pin at {}; write one, its collections filled: {pin}", file.display()));
    };
    let pin: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    let state = &pin["state"];
    if pin["code"] != code {
        return Some(format!(
            "{name}: its code() is {code:?}, its pin's {}: write the pin's \"code\" and \"state\" as code {code:?} keeps it",
            pin["code"]
        ));
    }
    let read = match serde_json::from_value::<A::State>(state.clone()) {
        Ok(read) => serde_json::to_value(read).unwrap(),
        Err(e) => return Some(format!("{name} (code {code:?}): its pinned state does not read ({e}): {MEND}")),
    };
    if let Some(at) = first_change(state, &read, "") {
        return Some(format!("{name} (code {code:?}): its State's shape changed at {at}: {MEND}"));
    }
    let unfilled = unfilled(state, "");
    (!unfilled.is_empty()).then(|| {
        format!(
            "{name}: its pin leaves {} empty, so a change of their shape is not seen: fill each",
            unfilled.join(", ")
        )
    })
}

/// The first path where `read` is not `kept`, with what each holds there.
fn first_change(kept: &Value, read: &Value, at: &str) -> Option<String> {
    match (kept, read) {
        (Value::Object(k), Value::Object(r)) => {
            k.keys().chain(r.keys().filter(|f| !k.contains_key(*f))).find_map(|f| {
                let path = format!("{at}/{f}");
                match (k.get(f), r.get(f)) {
                    (Some(k), Some(r)) => first_change(k, r, &path),
                    (Some(_), None) => Some(format!("{path} (kept, no longer written)")),
                    _ => Some(format!("{path} (written, never kept)")),
                }
            })
        }
        (Value::Array(k), Value::Array(r)) if k.len() == r.len() => {
            k.iter().zip(r).enumerate().find_map(|(i, (k, r))| first_change(k, r, &format!("{at}/{i}")))
        }
        _ => (kept != read).then(|| format!("{at} (kept {kept}, written {read})")),
    }
}

/// The paths of `v` that hold nothing: an empty collection or a null.
fn unfilled(v: &Value, at: &str) -> Vec<String> {
    match v {
        Value::Null => vec![at.to_string()],
        Value::Array(a) if a.is_empty() => vec![at.to_string()],
        Value::Object(o) if o.is_empty() => vec![at.to_string()],
        Value::Array(a) => a.iter().enumerate().flat_map(|(i, v)| unfilled(v, &format!("{at}/{i}"))).collect(),
        Value::Object(o) => o.iter().flat_map(|(f, v)| unfilled(v, &format!("{at}/{f}"))).collect(),
        _ => Vec::new(),
    }
}

/// Each aggregate the engine runs, by its type's path in the domain, with
/// what is wrong with its pin.
macro_rules! checked {
    ($($a:ty),+ $(,)?) => {
        vec![$((std::any::type_name::<$a>().trim_start_matches("factorium_domain::"), misfit::<$a>())),+]
    };
}

#[test]
fn each_aggregate_s_snapshot_code_changes_with_its_state_s_shape() {
    let checked = checked![
        checkout::Checkouts,
        issue::Issues,
        decided::Numbers,
        worker::Workers,
        declared::Gates,
        goal::GoalList,
        line::Lines,
        stack::Stacks,
        kit::Kits,
        settings::HostSettings,
        idle::Idles,
        heavy::Heavy,
        daemon::Daemons,
        watch::Watches,
        outbox::Outboxes,
        notice::NoticeLog,
        owner_chat::OwnerChat,
        tmp::TmpLeftovers,
    ];
    // The engine's model, `model()` in src/lib.rs, is the one list of them.
    let lib = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs")).unwrap();
    let mut run: Vec<&str> = lib.split(".aggregate::<").skip(1).filter_map(|s| s.split(">()").next()).collect();
    let mut pinned: Vec<&str> = checked.iter().map(|(a, _)| *a).collect();
    run.sort();
    pinned.sort();
    assert_eq!(pinned, run, "the aggregates checked here are those model() runs: add or remove each here");
    let misfits: Vec<String> = checked.into_iter().filter_map(|(_, m)| m).collect();
    assert!(misfits.is_empty(), "\n{}\n", misfits.join("\n"));
}

/// Old worker snapshots spell both parks as `parked`. The last limit
/// remains after its reset, including through later waits for the watch.
#[test]
fn worker_snapshots_keep_the_wait_and_where_a_comment_goes() {
    use outbox::Sender;
    use worker::{Behind, Declared, Limit, Route, Waiting, Worker, WorkerEvent::*, Workers};

    let mut w = Worker::default();
    let d = Declared { why: "download".into(), at: 1, until: 100, awake_until: None };
    let l = Limit { said: "quota".into(), at: 3, until: 30, goes_on: false };
    for (event, wait, route) in [
        (WaitDeclared(d.clone()), Waiting::Declared(d.clone()), Route::Session),
        (WorkerParked, Waiting::Parked(Behind::Declared(d.clone())), Route::Session),
        (WorkerUnparked, Waiting::Declared(d), Route::Session),
        (WorkerLimited(l), Waiting::Limited { until: 30 }, Route::Held),
        (WorkerResumed { at: 30 }, Waiting::None, Route::Session),
        (WorkerWaits { why: "stuck".into(), at: 31, observed: true }, Waiting::Watch, Route::Watch),
        (ParkedBehind { why: "dependency".into() }, Waiting::Parked(Behind::Watch), Route::Watch),
        (WorkerResumed { at: 32 }, Waiting::Parked(Behind::Active), Route::Session),
    ] {
        Workers::evolve(&mut w, event);
        assert_eq!(w.wait, wait);
        let read: Worker = serde_json::from_value(json!(&w)).unwrap();
        assert_eq!(read, w);
        assert_eq!(read.wait.route(Sender::Comment), route);
        assert_eq!(read.wait.route(Sender::Body), if route == Route::Watch { Route::Brief } else { route });
    }
}
