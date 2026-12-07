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
use crate::line::{Awaited, ListingFailed, Unlisted};
use crate::watch::Found;

/// The task kind of a promotion's mutants issue: it starts ahead of the
/// ordinary ones ([`ahead`]), and one is open per checkout at a time.
pub const KIND: &str = "promotion-mutants";

/// Whether an issue filed for `task` starts ahead of the ordinary ones,
/// behind the urgent: a promotion's mutants issue, which the base waits for.
pub fn ahead(task: Option<&Task>) -> bool {
    task.is_some_and(|t| t.kind == KIND)
}

/// The branch `slimfit.toml` holds the record of mutants at
/// (`[check] mutants_target`), if it holds it at one.
pub fn held_at(slimfit_toml: &str) -> Option<String> {
    let v: toml::Value = slimfit_toml.parse().ok()?;
    let target = v.get("check")?.get("mutants_target")?.as_str()?.trim();
    (!target.is_empty()).then(|| target.to_string())
}

/// Whether the range slimfit's `listing` (`check --mutants --target`) is of
/// owes a record of its mutants: it adds source lines or removes tests, and
/// holds no record yet. A record names a picker other than its author, or
/// `slimfit ratchet` would not have written it.
pub fn owes(listing: &Value) -> bool {
    let landing = &listing["landing"];
    let records = landing["records"].as_array().is_some_and(|r| !r.is_empty());
    crate::pick::due(landing) && !records
}

/// What slimfit's listing of a range answered, as it exited (`ok`) and printed (`out`, `err`):
/// the listing, or what it said instead, its fault and its fix: each of its `error`s' where it
/// refused, else the end of what it printed.
pub fn listed(ok: bool, out: &str, err: &str) -> Result<Value, (String, Option<String>)> {
    let said = serde_json::from_str::<Value>(out).ok();
    if let Some(listing) = said.clone().filter(|v| ok && v.get("error").is_none()) {
        return Ok(listing);
    }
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
            "{}; the next promotion of {checkout} lists again, and this goes once a listing succeeds. No listing \
             covers {}..{} again: to have its mutants picked, file an issue for that range by hand",
            fix.as_deref().unwrap_or("make the command slimfit ran work on this host, under the daemon's PATH"),
            short(from),
            short(tip)
        ),
    )
}

/// Until when (ms) a promotion waits at `now` for its open mutants issue
/// `filed`: within `bound` of its filing, while a worker holds it or can
/// start it; `None`, it goes on without it, the issue staying open.
pub fn waits(filed: Awaited, startable: bool, now: i64, bound: i64) -> Option<i64> {
    let until = filed.at + bound;
    (startable && now < until).then_some(until)
}

/// How many mutants of a promotion's range its mutants issue samples,
/// unpicked, after the picks (`slimfit help sample`).
pub const SAMPLE: usize = 5;

/// The mutants issue of the promotion of `proving` at `tip`, owing the
/// record of the range `from..tip` against `target`: its title, body and
/// task.
pub fn issue(proving: &str, target: &str, from: &str, tip: &str) -> (String, String, Task) {
    let short = |sha: &str| sha.get(..10).unwrap_or(sha).to_string();
    let title = format!("Mutants of {}..{}", short(from), short(tip));
    let body = format!(
        "The promotion of `{proving}` at `{tip}` owes the record of the mutants of everything landed since its \
         base: the range `{from}..{tip}` (`git log {from}..{tip}`). This checkout holds that record at its base \
         (`slimfit.toml`: `[check] mutants_target = \"{target}\"`; `slimfit help mutants-scope`, \"Held at the base \
         branch\"), so no landing in it carried one. The promotion waits for this issue's landing at most \
         `mutants_bound` from its filing; past it, it goes on, and this issue stays open, for the same range.\n\n\
         Your worktree holds the range; what landed after it is in your listing too. Every command takes the range \
         by its base, `--target {from}`:\n\n\
         1. `factorium worker pick-mutants --target {from}`: a second agent picks over the range's diff and \
         candidates, and it answers the commands that run and record the picks.\n\
         2. Run the picks as it answers, through `factorium worker exclusive --background`; then, once the picks \
         have ended, never beside them (both are slimfit runs of this worktree, sharing its `.slimfit/out/` and \
         `target/`, so one clobbers the other), the sample of the range, mutants nobody picked (`slimfit help \
         sample`): `factorium worker exclusive --background -- slimfit check --sample {SAMPLE} --target {from}` \
         (its verdict stays red until the range's record is written).\n\
         3. For each survivor, the picks' and the sample's (`sampled`), add a fast test that kills it, or loosen \
         it with its reason (`slimfit ratchet --loosen survived_mutants --reason \"<why>\" --target {from}`; a \
         sampled one that is equivalent, `slimfit keep --mutant <name> --reason \"<why>\"`); then the `slimfit \
         ratchet --target {from}` it answers, which writes the sample's record, `.slimfit/samples/<tip>.json`, \
         beside the range's.\n\
         4. Commit the tests and `.slimfit/` (its `samples/` too), and land them with `factorium worker done`, \
         as any change (its fast gate).\n"
    );
    (title, body, Task { kind: KIND.into(), files: Vec::new() })
}
