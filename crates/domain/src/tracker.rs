//! The tracker: every checkout, issue and worker as rows the CLI lists and
//! queries. A row's key is its stream's id, so every event of the stream
//! finds it; names and numbers are columns, queried like any other.
//!
//! The rows' shapes live here and nowhere else: the projection writes them
//! from each event decoded as its aggregate's own type, and the app reads
//! them back as the same types through the selections below.

use std::marker::PhantomData;

use factum_core::{Event, Op, Projection, Query, RowOp, Table, Uuid};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::checkout::{Add, Checkout, CheckoutEvent};
use crate::heavy::{HeavyEvent, LEARNS_FROM, Loads, Outcome, Used};
use crate::issue::{Filed, IssueEvent, IssueRef, Standing, Status as IssueStatus, starts_ahead};

use crate::worker::{self, Status as WorkerStatus, WorkerEvent};

pub const TRACKER: &str = "tracker";
const CHECKOUTS: &str = "checkouts";
const ISSUES: &str = "issues";
const WORKERS: &str = "workers";
const RUNS: &str = "heavy_runs";

/// A checkout's row is the checkout.
pub type CheckoutRow = Checkout;

/// An issue's row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IssueRow {
    pub checkout: String,
    pub number: u64,
    pub title: String,
    /// When it became ready (ms): filed, or readied from waiting for a
    /// person, whichever is later; the log's time of that event.
    #[serde(default)]
    pub ready_at: i64,
    #[serde(flatten)]
    pub standing: Standing,
    #[serde(flatten)]
    pub holder: Holder,
    /// The owner's urgent mark.
    #[serde(default)]
    pub urgent: bool,
    /// It starts ahead of the ordinary ones, behind the urgent
    /// ([`crate::issue::starts_ahead`]).
    #[serde(default)]
    pub ahead: bool,
    /// The issue it was filed from ([`Filed`]), if one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<IssueRef>,
    /// The Decided record whose overrule it was filed to carry out, if one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrules: Option<u64>,
}

/// The worker that holds an issue; `taken` is its queryable column.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Holder {
    pub taken: bool,
    pub worker: Option<Uuid>,
}

impl Holder {
    fn of(worker: Option<Uuid>) -> Holder {
        Holder { taken: worker.is_some(), worker }
    }
}

/// A worker's row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkerRow {
    pub worker: Uuid,
    pub checkout: String,
    pub number: u64,
    pub attempt: u32,
    pub harness: String,
    pub account: Option<String>,
    pub terminal: String,
    pub worktree: String,
    pub branch: String,
    /// When it started, in ms.
    pub started_at: i64,
    #[serde(flatten)]
    pub state: worker::Standing,
    /// Its terminal was closed and the backend no longer lists it.
    #[serde(default)]
    pub closed: bool,
    /// Why closing its terminal failed, the last time it was tried.
    pub close_failed: Option<String>,
}

/// A heavy command's row, by its entry: when it was asked (the place it
/// took: one kept from its asker's entry that left unstarted is that one's
/// ask), granted and ended, ms, and how its steps ran (factorium#308).
/// Asked again under a newer binary's rules, its ask is that one's, but for
/// when it was asked: it keeps its place, so its first ask.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunRow {
    pub entry: Uuid,
    pub what: String,
    /// The worker it is of: its own command's, or the one whose landing it
    /// gates; the column it is queried by.
    pub of: Option<Uuid>,
    /// It gates `of`'s landing.
    #[serde(default)]
    pub lands: bool,
    /// A hold across commands (`worker hold`), not a command.
    #[serde(default)]
    pub hold: bool,
    /// A gate, a line's or a worker's.
    #[serde(default)]
    pub gate: bool,
    pub asked_at: i64,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub outcome: Option<Outcome>,
    /// The host's readings at its start and at its end.
    #[serde(flatten)]
    pub load: Loads,
    /// Each time the queue began holding it for another kind of reason while it waited.
    #[serde(default, skip_serializing)]
    pub held_from: Vec<crate::heavy::HeldFrom>,
    /// It passed the line, a short command ([`crate::heavy::Queue::passes`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bypassed: bool,
}

/// Every heavy command of `worker`'s, and each gate of its landings, as asked.
pub fn runs_of(worker: Uuid) -> Rows<RunRow> {
    Rows::of(Query::table(RUNS).filter("of", Op::Eq, worker.to_string()).order_by("asked_at", false))
}

/// What the last runs measured of the command `costs_as` took, newest first:
/// what its cost is learned from ([`crate::heavy::cost`]).
pub fn used_by(costs_as: &str) -> Rows<Used> {
    let runs = Query::table(RUNS).filter("costs_as", Op::Eq, costs_as);
    Rows::of(runs.order_by("ended_at", true).limit(LEARNS_FROM))
}

/// What the CLI prints of a row: its columns kept only for queries left out.
pub fn shown<R: Serialize>(rows: &[R]) -> Value {
    let mut v = json!(rows);
    for row in v.as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut) {
        row.remove("listed");
        row.remove("taken");
    }
    v
}

/// A query of the tracker whose rows are `R`s.
pub struct Rows<R> {
    pub query: Query,
    row: PhantomData<R>,
}

impl<R: DeserializeOwned> Rows<R> {
    fn of(query: Query) -> Rows<R> {
        Rows { query, row: PhantomData }
    }

    /// The rows the query found, or why one is not an `R`.
    pub fn read(found: Vec<Value>) -> Result<Vec<R>, String> {
        found.into_iter().map(|r| serde_json::from_value(r).map_err(|e| format!("a tracker row: {e}"))).collect()
    }
}

/// The checkouts on the list, by name.
pub fn listed() -> Rows<CheckoutRow> {
    Rows::of(Query::table(CHECKOUTS).filter("listed", Op::Eq, true).order_by("name", false))
}

/// The issues of `checkout`, or of every checkout, open ones unless
/// `closed`; by checkout and number.
pub fn issues(checkout: Option<&str>, closed: bool) -> Rows<IssueRow> {
    let mut q = Query::table(ISSUES);
    if let Some(c) = checkout {
        q = q.filter("checkout", Op::Eq, c);
    }
    if !closed {
        q = q.filter("status", Op::Ne, json!(IssueStatus::Closed));
    }
    Rows::of(q.order_by("checkout", false).order_by("number", false))
}

/// The open issues a worker holds, by checkout and number.
pub fn held() -> Rows<IssueRow> {
    let q = Query::table(ISSUES).filter("status", Op::Ne, json!(IssueStatus::Closed)).filter("taken", Op::Eq, true);
    Rows::of(q.order_by("checkout", false).order_by("number", false))
}

/// The ready issues no worker holds, by checkout and number; the order
/// they start in is the start's ([`crate::start::decide`]).
pub fn untaken() -> Rows<IssueRow> {
    let q = Query::table(ISSUES).filter("status", Op::Eq, json!(IssueStatus::Ready)).filter("taken", Op::Eq, false);
    Rows::of(q.order_by("checkout", false).order_by("number", false))
}

/// The issues of every checkout that wait for a person.
pub fn asking() -> Rows<IssueRow> {
    Rows::of(Query::table(ISSUES).filter("status", Op::Eq, json!(IssueStatus::WaitingForHuman)))
}

/// The issues filed from issue `from` ([`Filed`]), by number: filed again, or
/// to carry out an overrule of a record made in it.
pub fn filed_from(from: &IssueRef) -> Rows<IssueRow> {
    let q = Query::table(ISSUES).filter("checkout", Op::Eq, from.checkout.as_str());
    Rows::of(q.filter("from", Op::Eq, from.to_string()).order_by("number", false))
}

/// The last-numbered issue of `checkout`.
pub fn last_issue(checkout: &str) -> Rows<IssueRow> {
    Rows::of(Query::table(ISSUES).filter("checkout", Op::Eq, checkout).order_by("number", true).limit(1))
}

/// Every checkout ever listed, on the list now or not.
pub fn checkouts() -> Rows<CheckoutRow> {
    Rows::of(Query::table(CHECKOUTS))
}

/// The table whose row, keyed by a stream of `aggregate`, names what the
/// stream is of, as factorium's answers name it: an issue's, a worker's.
pub fn naming(aggregate: &str) -> Option<&'static str> {
    match aggregate {
        "issue" => Some(ISSUES),
        "worker" => Some(WORKERS),
        _ => None,
    }
}

/// The names in such a row: its `checkout` and `number`, and a worker's `worker`.
pub fn names(row: &Value) -> serde_json::Map<String, Value> {
    ["worker", "checkout", "number"]
        .into_iter()
        .filter_map(|k| row.get(k).filter(|v| !v.is_null()).map(|v| (k.to_owned(), v.clone())))
        .collect()
}

/// The workers in `status`, or the live ones, or with `all` every one;
/// oldest status first.
pub fn workers(status: Option<WorkerStatus>, all: bool) -> Rows<WorkerRow> {
    let q = match status {
        Some(s) => Query::table(WORKERS).filter("status", Op::Eq, json!(s)),
        None if all => Query::table(WORKERS),
        None => Query::table(WORKERS).filter("status", Op::Ne, json!(WorkerStatus::Ended)),
    };
    Rows::of(q.order_by("since", false))
}

pub struct Tracker;

/// An event as its aggregate's own type.
pub fn decode<E: DeserializeOwned>(e: &Event) -> Result<E, String> {
    let tagged = if e.data.is_null() { json!({ "type": e.kind }) } else { json!({ "type": e.kind, "data": e.data }) };
    serde_json::from_value(tagged).map_err(|err| format!("{}: {err}", e.kind))
}

fn row(of: impl Serialize) -> Value {
    serde_json::to_value(of).unwrap_or(Value::Null)
}

impl Projection for Tracker {
    fn name(&self) -> &str {
        TRACKER
    }

    /// "6": rows rebuilt from the log, so a row kept with a status of an
    /// older name (`parked`, before factorium#95) holds the current one.
    /// "7": the heavy runs' rows (factorium#308), built from the log.
    /// "8": an issue's row holds its urgent mark.
    /// "9": and whether it starts ahead of the ordinary ones.
    /// "10": each issue's row keeps when it became ready, from the log.
    /// "11": and what it was filed from, read from its title and body when
    /// its event does not keep it.
    /// "12": a heavy run's row holds what it took, by the command it teaches the cost of.
    /// "13": and whether it is a gate, by its asker.
    /// "14": and when it was first asked, kept when asked again.
    fn version(&self) -> u32 {
        14
    }

    fn tables(&self) -> Vec<Table> {
        vec![
            Table::new(CHECKOUTS, &["name", "listed"]).index(&["name"]),
            Table::new(ISSUES, &["checkout", "number", "status", "taken", "from"])
                .index(&["checkout", "status", "number"]),
            Table::new(WORKERS, &["checkout", "number", "status", "since", "started_at"]).index(&["status"]),
            Table::new(RUNS, &["of", "asked_at", "costs_as", "ended_at"])
                .index(&["of"])
                .index(&["costs_as", "ended_at"]),
        ]
    }

    fn project(&self, e: &Event) -> Result<Vec<RowOp>, String> {
        let key = e.stream.id;
        let put = |table: &str, row: Value| vec![RowOp::Put { table: table.into(), key: key.to_string(), row }];
        let merge =
            |table: &str, fields: Value| vec![RowOp::Merge { table: table.into(), key: key.to_string(), fields }];
        Ok(match e.stream.aggregate.as_str() {
            "checkout" => match decode(e)? {
                CheckoutEvent::CheckoutAdded(Add { name, path, base, proving, role }) => {
                    put(CHECKOUTS, row(Checkout { name, path, base, proving, listed: true, role, idle_off: false }))
                }
                CheckoutEvent::CheckoutRemoved => merge(CHECKOUTS, json!({ "listed": false })),
                CheckoutEvent::RoleNamed { role } => merge(CHECKOUTS, json!({ "role": role })),
                CheckoutEvent::IdleTurned { off } => merge(CHECKOUTS, json!({ "idle_off": off })),
            },
            "issue" => {
                let event: IssueEvent = decode(e)?;
                let mut standing = event.standing();
                let mut ops = match event {
                    IssueEvent::IssueOpened { checkout, number, title, body, urgent, ahead, tasks, filed, .. } => {
                        let (standing, holder) = (standing.take().unwrap_or_default(), Holder::of(None));
                        let (ahead, ready_at) = (starts_ahead(ahead, &tasks), e.meta.now.0);
                        let (from, overrules) = match filed {
                            Some(f) => (Some(f.from), f.overrules),
                            None => Filed::read(&title, &body),
                        };
                        let r = IssueRow {
                            checkout,
                            number,
                            title,
                            ready_at,
                            standing,
                            holder,
                            urgent,
                            ahead,
                            from,
                            overrules,
                        };
                        put(ISSUES, row(r))
                    }
                    IssueEvent::UrgentMarked { urgent } => merge(ISSUES, json!({ "urgent": urgent })),
                    IssueEvent::IssueEdited { title, .. } => merge(ISSUES, json!({ "title": title })),
                    IssueEvent::IssueReadied => merge(ISSUES, json!({ "ready_at": e.meta.now.0 })),
                    IssueEvent::IssueTaken { worker } => merge(ISSUES, row(Holder::of(Some(worker)))),
                    IssueEvent::IssueReleased | IssueEvent::IssueClosed { .. } => merge(ISSUES, row(Holder::of(None))),
                    _ => Vec::new(),
                };
                ops.extend(standing.into_iter().flat_map(|st| merge(ISSUES, row(st))));
                ops
            }
            "worker" => {
                let event: WorkerEvent = decode(e)?;
                match (event.standing(), event) {
                    (Some(state), WorkerEvent::WorkerStarted(s)) => put(
                        WORKERS,
                        row(WorkerRow {
                            worker: key,
                            checkout: s.checkout,
                            number: s.number,
                            attempt: s.attempt,
                            harness: s.harness,
                            account: s.account,
                            terminal: s.terminal,
                            worktree: s.worktree,
                            branch: s.branch,
                            started_at: s.at,
                            state,
                            closed: false,
                            close_failed: None,
                        }),
                    ),
                    (Some(state), _) => merge(WORKERS, row(state)),
                    (None, WorkerEvent::SessionClosed { failed }) => {
                        merge(WORKERS, json!({ "closed": failed.is_none(), "close_failed": failed }))
                    }
                    (None, _) => Vec::new(),
                }
            }
            "heavy" => {
                let at = e.meta.now.0;
                let merge_run = |entry: Uuid, fields: Value| {
                    vec![RowOp::Merge { table: RUNS.into(), key: entry.to_string(), fields }]
                };
                match decode(e)? {
                    HeavyEvent::HeavyQueued { ask, at, place, .. } => {
                        let (of, lands, hold) = (ask.asker.of(), ask.asker.lands(), ask.asker.hold_for().is_some());
                        let mut ops = merge_run(
                            ask.id,
                            json!({ "entry": ask.id, "what": ask.what, "of": of, "lands": lands, "hold": hold,
                                "gate": ask.asker.gates() }),
                        );
                        // Asked again (under new rules), it keeps its place: the row its first ask.
                        let first = json!({ "asked_at": place.unwrap_or(at) });
                        ops.push(RowOp::Fill { table: RUNS.into(), key: ask.id.to_string(), fields: first });
                        ops
                    }
                    HeavyEvent::HeavyStarted { id, at, load, waited_out, held, bypassed, .. } => merge_run(
                        id,
                        json!({ "started_at": at, "start_load": load, "waited_out": waited_out, "held_from": held,
                            "bypassed": bypassed }),
                    ),
                    HeavyEvent::HeavyEnded { id, outcome, load, used, .. } => {
                        // Not measured, its row teaches no command's cost.
                        let (costs_as, Used { cpu_ms, took_ms }) =
                            used.map_or_else(Default::default, |(c, u)| (Some(c), u));
                        merge_run(
                            id,
                            json!({ "ended_at": at, "outcome": outcome, "end_load": load,
                                "costs_as": costs_as, "cpu_ms": cpu_ms, "took_ms": took_ms }),
                        )
                    }
                    HeavyEvent::HeavyRuns(_)
                    | HeavyEvent::HeavyHeld { .. }
                    | HeavyEvent::HeavyRules(_)
                    | HeavyEvent::HeavyMarked { .. }
                    | HeavyEvent::HeavyHalted(_)
                    | HeavyEvent::HeavyDown(_)
                    | HeavyEvent::HeavySwap(_)
                    | HeavyEvent::HeavyReleasing { .. } => Vec::new(),
                }
            }
            _ => Vec::new(),
        })
    }
}
