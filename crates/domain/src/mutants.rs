//! A checkout whose `slimfit.toml` holds the record of its mutants at its
//! base branch (`[check] mutants_target`, `slimfit help mutants-scope`): a
//! landing waits for its fast gate alone, and before a promotion's slow gate
//! the range landed since the base owes one record, picked, run and answered
//! by one worker on an issue filed for it. What is read here
//! is `slimfit.toml` and slimfit's listing of the range; what is decided is
//! whether the promotion goes, waits for that issue, or files it, and the
//! issue's words.

use serde_json::Value;

use crate::idle::Task;
use crate::issue::Open;
use crate::line::{Awaited, Listing, ListingFailed, Unlisted};
use crate::watch::Found;

/// The task kind of a promotion's mutants issue: it starts ahead of the
/// ordinary ones ([`crate::issue::starts_ahead`]), past its checkout's cap,
/// and one is open per checkout at a time.
pub const KIND: &str = "promotion-mutants";

/// Whether an issue filed for `tasks` is a promotion's mutants issue, which
/// the base waits for.
pub fn owed(tasks: &[Task]) -> bool {
    tasks.iter().any(|t| t.kind == KIND)
}

/// The branch `slimfit.toml` holds the record of mutants at
/// (`[check] mutants_target`), if it holds it at one.
pub fn held_at(slimfit_toml: &str) -> Option<String> {
    let v: toml::Value = slimfit_toml.parse().ok()?;
    let target = v.get("check")?.get("mutants_target")?.as_str()?.trim();
    (!target.is_empty()).then(|| target.to_string())
}

/// A promotion's listing, or its fault and possible fix.
pub type ListingAnswer = Result<Value, (String, Option<String>)>;

/// What a promotion knows before its gate. An open issue carries whether a
/// worker holds it or could start it. The memo covers a range while its gate queues.
pub struct Look<'a> {
    pub checkout: &'a str,
    pub proving: &'a str,
    pub base: &'a str,
    pub tip: &'a str,
    pub target: Option<String>,
    pub open: Option<(Awaited, bool)>,
    pub now: i64,
    pub bound: i64,
    pub by_hand: bool,
    pub memo: Option<(String, String)>,
    pub answer: Option<&'a ListingAnswer>,
}

/// The listing event and memo to keep, and what to do next.
pub struct Plan {
    pub record: Option<Listing>,
    pub remember: Option<(String, String)>,
    pub action: Next,
}

pub enum Next {
    Go,
    Wait { number: u64, until: i64 },
    List(String),
    File { issue: Box<Open>, from: String },
}

/// One issue at a time, within its bound. By hand the listing still counts
/// for doctor, but nothing owed holds the promotion (ADR 0006).
pub fn next(look: Look<'_>) -> Plan {
    let Look { checkout, proving, base, tip, target, open, now, bound, by_hand, memo, answer } = look;
    let mut plan = Plan { record: None, remember: None, action: Next::Go };
    let record = |failed| Some(Listing { checkout: checkout.into(), failed });
    let Some(target) = target else {
        plan.record = record(None);
        return plan;
    };
    if !by_hand && let Some((filed, startable)) = open {
        if let Some(until) = waits(&filed, startable, now, bound) {
            plan.action = Next::Wait { number: filed.number, until };
        }
        return plan;
    }
    if memo.is_some_and(|(from, to)| from == base && to == tip) {
        return plan;
    }
    let Some(answer) = answer else {
        plan.action = Next::List(target);
        return plan;
    };
    if let Ok(listing) = answer
        && owes(listing)
        && !by_hand
    {
        let from = listing["landing"]["from"].as_str().unwrap_or(&target).to_string();
        let issue = issue(checkout, proving, &target, (&from, tip), AWAITED);
        plan.action = Next::File { issue: Box::new(issue), from };
    } else {
        plan.remember = Some((base.into(), tip.into()));
    }
    let failed = answer.as_ref().err().cloned();
    plan.record = record(failed.map(|(fault, fix)| ListingFailed { from: base.into(), tip: tip.into(), fault, fix }));
    plan
}

/// Whether the range slimfit's `listing` (`check --mutants --target`) is of
/// owes a record of its mutants: it adds source lines or removes tests, and
/// holds no record yet, once those of the range before are out of it
/// ([`only_its_own`]). A record names a picker other than its author, or
/// `slimfit ratchet` would not have written it.
pub fn owes(listing: &Value) -> bool {
    let landing = &listing["landing"];
    let records = landing["records"].as_array().is_some_and(|r| !r.is_empty());
    crate::pick::due(landing) && !records
}

/// `listing` with those of its `records` alone that were made of its range, as `its_own` says of
/// each file: the mutants issue of the range before, which its promotion did not wait out, lands
/// its record in this one.
pub fn only_its_own(mut listing: Value, its_own: impl Fn(&str) -> bool) -> Value {
    if let Some(records) = listing.pointer_mut("/landing/records").and_then(Value::as_array_mut) {
        records.retain(|r| r.as_str().is_none_or(&its_own));
    }
    listing
}

/// The commit whose working tree slimfit made the text `record` of: its `tree`,
/// `<commit>[+<its changes>]`.
pub fn made_at(record: &str) -> Option<String> {
    let record: Value = serde_json::from_str(record).ok()?;
    let commit = record["tree"].as_str()?.split('+').next()?;
    (commit.len() >= 40 && commit.bytes().all(|b| b.is_ascii_hexdigit())).then(|| commit.to_string())
}

/// What slimfit's listing of a range answered, as it exited (`ok`) and printed (`out`, `err`):
/// the listing, or what it said instead, its fault and its fix: each of its `error`s' where it
/// refused, else the end of what it printed.
pub fn listed(ok: bool, out: &str, err: &str) -> ListingAnswer {
    let said = match serde_json::from_str::<Value>(out).ok() {
        Some(listing) if ok && listing.get("error").is_none() => return Ok(listing),
        other => other,
    };
    let errors = said.as_ref().and_then(|v| v["error"].as_array()).filter(|e| !e.is_empty());
    if let Some(errors) = errors {
        let all = |key: &str| errors.iter().filter_map(|e| e[key].as_str()).collect::<Vec<_>>().join("; ");
        let fix = Some(all("fix")).filter(|f| !f.is_empty());
        return Err((all("fault"), fix));
    }
    let printed = format!("{out}\n{err}");
    let lines: Vec<&str> = printed.lines().map(str::trim_end).filter(|l| !l.is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(TAIL)..].join("\n");
    let why = if ok { "it answered no listing" } else { "it failed" };
    Err((if tail.is_empty() { format!("{why}, printing nothing") } else { format!("{why}: {tail}") }, None))
}

/// How many of its last lines stand for a listing slimfit answered with no fault of its own.
const TAIL: usize = 5;

/// Doctor's finding of `checkout`'s range promoted without its mutants, `unlisted`.
pub fn unlisted(checkout: &str, u: &Unlisted) -> Found {
    let short = |sha: &str| sha.get(..10).unwrap_or(sha).to_string();
    let Unlisted { failed: ListingFailed { from, tip, fault, fix }, at } = u;
    let then = crate::when::utc(*at);
    Found::new(
        format!("listing:{checkout}"),
        format!(
            "{checkout}: promoted {}..{} without its mutants: slimfit's listing of the range failed (last at {then}): \
             {fault}",
            short(from),
            short(tip)
        ),
        format!(
            "{}; then, as no later listing covers {}..{} again, `factorium issue add-mutants {checkout}` files the \
             issue that picks its mutants, and this goes. It goes too once a later promotion of {checkout} lists its \
             own range, that one's mutants left unpicked",
            fix.as_deref().unwrap_or("make the command slimfit ran work on this host, under the daemon's PATH"),
            short(from),
            short(tip)
        ),
    )
}

/// Where slimfit keeps a change's record of its mutants: a range's `records`, as its listing
/// counts them, are the files a commit of the range added here.
pub const RECORDS: &str = ".slimfit/mutants/";

/// Why the open mutants issue of `range` (`from..tip`) closes: `base`, fetched from origin, holds
/// its tip and a record made of it, `file`, added by `commit` (another host owing the same range
/// may have recorded and promoted it).
pub fn recorded_why(range: &str, base: &str, (commit, file): &(String, String)) -> String {
    format!(
        "origin's `{base}` holds the record of the mutants of `{range}`: `{file}`, added by {commit}; nothing is owed here"
    )
}

/// Until when (ms) a promotion waits at `now` for its open mutants issue
/// `filed`: within `bound` of its filing, while a worker holds it or can
/// start it; `None`, it goes on without it, the issue staying open.
pub fn waits(filed: &Awaited, startable: bool, now: i64, bound: i64) -> Option<i64> {
    let until = filed.at + bound;
    (startable && now < until).then_some(until)
}

/// How many mutants of a promotion's range its mutants issue samples,
/// unpicked, in the run of its picks (`slimfit help sample`).
pub const SAMPLE: usize = 5;

/// What a promotion's own mutants issue says of the promotion's wait for it.
const AWAITED: &str = "The promotion waits for this issue's landing at most `mutants_bound` from its filing; past it, \
                       it goes on, and this issue stays open, for the same range.";

/// What the mutants issue of a range promoted without its mutants says in its place.
const MISSED: &str = "That promotion is done: slimfit's listing of the range failed, so it went on without this \
                      issue, which was filed since. Nothing waits for it.";

/// The mutants issue of `checkout`'s range `u`, promoted without one: a promotion's own, but that
/// nothing waits for it.
pub fn missed(checkout: &str, proving: &str, target: &str, u: &Unlisted) -> Open {
    issue(checkout, proving, target, (&u.failed.from, &u.failed.tip), MISSED)
}

/// The mutants issue of the promotion of `proving` at `tip`, owing the
/// record of the range `from..tip` against `target`: its title, body, which
/// says what `waits` for it, and task.
fn issue(checkout: &str, proving: &str, target: &str, (from, tip): (&str, &str), waits: &str) -> Open {
    let short = |sha: &str| sha.get(..10).unwrap_or(sha).to_string();
    let title = format!("Mutants of {}..{}", short(from), short(tip));
    let body = format!(
        "The promotion of `{proving}` at `{tip}` owes the record of the mutants of everything landed since its \
         base: the range `{from}..{tip}` (`git log {from}..{tip}`). This checkout holds that record at its base \
         (`slimfit.toml`: `[check] mutants_target = \"{target}\"`; `slimfit help mutants-scope`, \"Held at the base \
         branch\"), so no landing in it carried one. {waits}\n\n\
         Your worktree holds the range; what landed after it is in your listing too. Every command takes the range \
         by its base, `--target {from}`:\n\n\
         1. `factorium worker pick-mutants --target {from}`: a second agent picks over the range's diff and \
         candidates, and it answers the commands that run and record the picks.\n\
         2. Run the picks as it answers, through `factorium worker exclusive --background`, with the sample of \
         the range, mutants nobody picked (`slimfit help sample`, \"Where it runs\"), given to that one run: \
         `slimfit check --target {from} --mutants <name>... --why <why>... --sample {SAMPLE}`; when it picked \
         none, `factorium worker exclusive --background -- slimfit check --sample {SAMPLE} --target {from}`. One \
         run draws the sample with the picks left out; a second slimfit run of this worktree, beside it or after \
         it, before `record-mutants`, would replace the picks' measurement in `.slimfit/out/`, and \
         `record-mutants` then refuses. Its verdict stays red until the range's record is written.\n\
         3. For each survivor, the picks' and the sample's (`sampled`), add a fast test that kills it, or loosen \
         it with its reason (`slimfit ratchet --loosen survived_mutants --reason \"<why>\" --target {from}`; a \
         sampled one that is equivalent, `slimfit keep --mutant <name> --reason \"<why>\"`). A test edits the \
         tree, which drops the picks' measurement: once your tests are in, run step 2's run again on the edited \
         tree, the same command, with the same `--target {from}` and `--sample {SAMPLE}` (`slimfit record-mutants \
         --help`, \"When to run it\"), and only then the \
         `record-mutants` and the `slimfit ratchet --target {from}` it answers, in that order: the ratchet writes \
         the sample's record, `.slimfit/samples/<tip>.json`, beside the range's.\n\
         4. Commit the tests and `.slimfit/` (its `samples/` too), and land them with `factorium worker done`, \
         as any change (its fast gate).\n"
    );
    let task = Task { kind: KIND.into(), ..Task::default() };
    Open { checkout: checkout.into(), title, body, tasks: vec![task], ..Open::default() }
}
