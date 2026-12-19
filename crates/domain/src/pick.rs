//! A worker's mutants, picked by a second agent: the one question it is
//! asked — slimfit's goal for the picker, the change's diff and its
//! candidates, as slimfit and git gave them (the candidates compact, a diff
//! too large cut to fit) — and what its answer must be to be taken: picks by the exact names
//! listed, each with one line of why, or one line of why none is worth one
//! and the listed name likeliest to survive. The rules of picking are slimfit's
//! (`slimfit help picker`), not restated here.

use serde::Deserialize;
use serde_json::{Value, json};

/// At most this many picks: slimfit runs no more of one change.
pub const MOST: usize = 5;

/// The most bytes of a diff a question holds.
const DIFF_MOST: usize = 120_000;

/// The most bytes of a whole question, its diff fitted to what room the rest
/// leaves: under the ~190 KB stdin cap observed on agy, which cut 79639 bytes
/// off a ~270 KB question; a 367 KB one, its listing 264 KB (`slimfit check
/// --mutants --target 488e653e3b` at 78f86356ed: 1086 functions), reached
/// agy and grok cut inside the listing.
const QUESTION_MOST: usize = 170_000;

/// What the picker answered, as taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picked {
    /// Each pick's name, as listed, and why; and the names picked that
    /// slimfit does not list, dropped.
    Picks { picks: Vec<(String, String)>, unlisted: Vec<String> },
    /// Why no mutant of the change is worth running.
    None(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Said {
    #[serde(default)]
    picks: Vec<Pick>,
    none: Option<String>,
    likeliest: Option<String>,
}

#[derive(Deserialize)]
struct Pick {
    name: String,
    why: String,
}

/// The question the picker is asked: `goal` (slimfit's picker topic),
/// slimfit's `listing` (`check --mutants`) in compact JSON, the one form its
/// answer takes, then the change's `diff`, as [`fitted`], last so tail
/// truncation never hides the candidates or answer form.
pub fn question(goal: &str, diff: &str, listing: &Value) -> String {
    let (how, compact) = (how(&form()), listing.to_string());
    let ask = |diff: &str| {
        format!("{goal}\n\n# The candidates\n\n```json\n{compact}\n```\n\n{how}\n# The diff\n\n```diff\n{diff}\n```\n")
    };
    ask(&fitted(diff, listing, ask("").len()))
}

/// The change's `diff` as a question holds it beside `rest` bytes of the
/// rest: whole up to [`DIFF_MOST`] bytes and the room [`QUESTION_MOST`]
/// leaves; past it, the largest files' diffs left out until it fits, those
/// of files slimfit's `listing` has candidates in last, each still named
/// with its size.
fn fitted(diff: &str, listing: &Value, rest: usize) -> String {
    let most = DIFF_MOST.min(QUESTION_MOST.saturating_sub(rest));
    // Only a file's header starts a line so: a line of its contents starts with ` `, `+`, `-` or `\`.
    let starts = diff.match_indices("diff --git ").map(|(at, _)| at);
    let mut starts: Vec<usize> = starts.filter(|at| *at == 0 || diff[..*at].ends_with('\n')).collect();
    starts.push(diff.len());
    let mut files: Vec<String> = starts.windows(2).map(|w| diff[w[0]..w[1]].to_string()).collect();
    let header = |file: &str| file.lines().next().unwrap_or_default().to_string();
    let within: Vec<String> = ["candidates", "functions"]
        .iter()
        .flat_map(|of| entries(listing, of))
        .filter_map(|e| Some(format!("/{}", e["file"].as_str()?)))
        .collect();
    let mut order: Vec<usize> = (0..files.len()).collect();
    order.sort_by_key(|i| {
        let named = header(&files[*i]);
        (within.iter().any(|f| named.ends_with(f.as_str())), std::cmp::Reverse(files[*i].len()))
    });
    let mut size = diff.len();
    for i in order {
        if size <= most {
            break;
        }
        let was = files[i].len();
        files[i] = format!("{}\n(left out for its size: {was} bytes)\n", header(&files[i]));
        size = size - was + files[i].len();
    }
    files.concat()
}

/// The one form the picker's answer takes.
pub fn form() -> String {
    format!(
        "{{\"picks\": [{{\"name\": \"<a candidate's exact name>\", \"why\": \"<one line>\"}}]}} with at most {MOST} \
         picks, or {{\"none\": \"<one line of why no mutant is worth running>\", \"likeliest\": \"<the exact name of \
         the candidate likeliest to survive all the same>\"}}, `likeliest` left out only when slimfit lists no candidate."
    )
}

/// How a second agent answers: one JSON object of `form`.
fn how(form: &str) -> String {
    format!("# How to answer\n\nAnswer one JSON object and nothing else: {form}\n")
}

/// What a second agent whose answer was not taken is asked once more, in
/// the same session: only `why` not, and the one `form` its answer takes.
pub fn again(why: &str, form: &str) -> String {
    format!("Your answer was not taken: {why}.\n\n{}", how(form))
}

/// Why none is picked when slimfit lists no candidates of a change that
/// needs no record of its mutants: no picker is asked.
pub const UNLISTED: &str = "slimfit lists no candidates";

/// slimfit's `check --mutants`, as it answered (`ok`, what it printed):
/// what the picker is given — its listing, or, when it lists no candidate
/// (an empty one, or its refusal that the tool listed no mutants of the
/// change, slimfit#77), what it printed, since the gate still wants a
/// record of none when the change adds source lines (factorium#247); `None`
/// only when it lists none and its `landing` says the change adds no source
/// line and removes no test, so no record is due; else why it is not a
/// listing.
pub fn listing(ok: bool, out: &str) -> Result<Option<Value>, String> {
    let said: Value = serde_json::from_str(out).map_err(|e| format!("{e}: {out}"))?;
    let unlisted = |e: &Value| e["fault"].as_str().is_some_and(|f| f.contains("listed no mutants of the change"));
    let faults = said["error"].as_array().filter(|f| !f.is_empty());
    let due = due(&said["landing"]);
    match ok {
        true if names(&said).is_empty() && !due => Ok(None),
        true => Ok(Some(said)),
        false if faults.is_some_and(|f| f.iter().all(unlisted)) => Ok(Some(said)),
        false => Err(out.trim().to_string()),
    }
}

/// Whether slimfit's `landing` of a change, or of a range, wants a record of
/// its mutants: it adds source lines, or removes tests.
pub fn due(landing: &Value) -> bool {
    let removes = landing["removed_tests"].as_object().is_some_and(|r| r.values().any(|t| t != &json!([])));
    landing["lines"].as_u64() != Some(0) || removes
}

/// The worker's answer when slimfit lists no candidates of a change that
/// needs no record — none, why, no picker, `author` and the ratchet that
/// follows — and the line its issue keeps.
pub fn unlisted(author: &str) -> (Value, String) {
    let next = "factorium worker exclusive -- slimfit ratchet; commit .slimfit/ with the change";
    let said = json!({ "none": UNLISTED, "picker": null, "author": author, "next": next });
    (said, format!("pick-mutants: no picker asked; {UNLISTED}"))
}

/// The candidates' names in slimfit's `listing` (`{"candidates": {suite:
/// [{"name", …}]}}`).
pub fn names(listing: &Value) -> Vec<&str> {
    entries(listing, "candidates").filter_map(|c| c["name"].as_str()).collect()
}

/// Every suite's entries `of` slimfit's `listing` (`candidates`, or a
/// grouped one's `functions`).
fn entries<'a>(listing: &'a Value, of: &str) -> impl Iterator<Item = &'a Value> {
    let suites = listing[of].as_object().into_iter().flat_map(|s| s.values());
    suites.filter_map(Value::as_array).flatten()
}

/// The one JSON object in the `text` a second agent answered as `role`
/// (fenced or not), from its first `{` to its last `}`, as `T`; or why
/// not, in one line, without the text.
fn object<T: serde::de::DeserializeOwned>(text: &str, role: &str) -> Result<T, String> {
    let (from, to) = (text.find('{'), text.rfind('}'));
    let object = from.zip(to).and_then(|(from, to)| text.get(from..=to));
    let object = object.ok_or_else(|| format!("the {role} answered no JSON object"))?;
    serde_json::from_str(object).map_err(|e| format!("the {role}'s answer is not as asked ({e})"))
}

/// What a picker's why none says when its question reached it cut, so its
/// none judges nothing (agy's, on a 367 KB question: "Input was truncated
/// before the diff"), lower case.
const MISSING: [&str; 9] = [
    "truncated",
    "cut off",
    "not provided",
    "not given",
    "not included",
    "never saw",
    "input was",
    "was missing",
    "were missing",
];

/// The picker's answer `text` taken against slimfit's `listing`: its one
/// JSON object (fenced or not), picks of which those of names slimfit does
/// not list are dropped and named, at least one listed, each why one line;
/// or why none, which names a listed candidate when there is one and does
/// not say its input was missing ([`MISSING`]): a picker whose question was
/// cut before the candidates can name none, and its none is no judgement of
/// them; or why it is not taken, in one line, without the text. A grouped
/// listing (`functions`) spells out only some of its candidates: a pick it
/// does not is taken when slimfit lists it in full, as `full` answers the
/// `--function` listing of the functions named (`<file>: <function>`).
pub fn read(text: &str, listing: &Value, full: impl Fn(&[String]) -> Result<Value, String>) -> Result<Picked, String> {
    let said: Said = object(text, "picker")?;
    let one_line = |why: &str| !why.trim().is_empty() && !why.contains('\n');
    let mut listed: Vec<String> = names(listing).into_iter().map(String::from).collect();
    let bare = listed.is_empty() && entries(listing, "functions").next().is_none();
    let named = said.picks.iter().map(|p| &p.name).chain(&said.likeliest);
    let unspelled: Vec<&str> = named.filter(|n| !listed.contains(n)).map(String::as_str).collect();
    let within = functions(listing, &unspelled);
    if !within.is_empty() {
        listed.extend(names(&full(&within)?).into_iter().map(String::from));
    }
    match (said.picks.is_empty(), said.none) {
        (true, Some(why)) if one_line(&why) && MISSING.iter().any(|m| why.to_lowercase().contains(m)) => {
            Err(format!("the picker answered none because its input was missing: {}", why.trim()))
        }
        (true, Some(why)) if one_line(&why) => match bare || said.likeliest.is_some_and(|l| listed.contains(&l)) {
            true => Ok(Picked::None(why.trim().into())),
            false => Err("the picker answered none, and no candidate slimfit lists as its `likeliest`".into()),
        },
        (false, None) if said.picks.len() <= MOST => {
            let (said, unlisted): (Vec<Pick>, Vec<Pick>) =
                said.picks.into_iter().partition(|p| listed.contains(&p.name));
            let unlisted: Vec<String> = unlisted.into_iter().map(|p| p.name).collect();
            if said.is_empty() {
                return Err(format!("the picker picked only names slimfit does not list: `{}`", unlisted.join("`, `")));
            }
            let mut picks = Vec::new();
            for p in said {
                if !one_line(&p.why) {
                    return Err(format!("the picker gave `{}` no one line of why", p.name));
                }
                picks.push((p.name, p.why.trim().to_string()));
            }
            Ok(Picked::Picks { picks, unlisted })
        }
        _ => Err(format!("the picker answered neither 1 to {MOST} picks nor one line of why none")),
    }
}

/// The functions of a grouped `listing` (`{"functions": {suite: [{"file",
/// "function", …}]}}`) that may hold the `picked` names, as `--function`
/// takes them: those in the file a name starts with (`<file>:<line>:…`).
fn functions(listing: &Value, picked: &[&str]) -> Vec<String> {
    let in_file =
        |f: &&Value| f["file"].as_str().is_some_and(|file| picked.iter().any(|n| n.starts_with(&format!("{file}:"))));
    let key = |f: &Value| Some(format!("{}: {}", f["file"].as_str()?, f["function"].as_str()?));
    entries(listing, "functions").filter(in_file).filter_map(key).collect()
}

/// What the line an issue keeps says of an answer taken on the second ask.
pub const AGAIN: &str = "answered as asked when asked again";

/// Who was asked and who made the change, and what asking took.
#[derive(Debug, Clone)]
pub struct Taken<'a> {
    /// The second agent's harness, session and model, as `slimfit record-mutants
    /// --picker` (and `record-growth --reviewer`) takes it.
    pub harness: &'a str,
    pub session: &'a str,
    pub model: &'a str,
    /// The account it ran on; `None`: the host's own login.
    pub account: Option<&'a str>,
    /// The worker's id, as `--author` takes it.
    pub author: String,
    pub took_ms: u64,
    pub tokens_in: u64,
    pub tokens_out: u64,
    /// The ones asked before it that failed, in turn: harness and why, of
    /// which the first line is kept.
    pub fell_back: &'a [(String, String)],
    /// Whether its first answer was not taken and the one it gave asked
    /// again was; what asking took is of both.
    pub asked_again: bool,
}

impl Taken<'_> {
    /// The second agent's id, `harness:session:model`.
    pub fn id(&self) -> String {
        format!("{}:{}:{}", self.harness, self.session, self.model)
    }

    /// What the worker is answered of who was asked, as its `role`
    /// (`picker`, `reviewer`), and what it took.
    pub fn said(&self, role: &str) -> Value {
        let mut said = json!({ role: self.id(), "author": self.author, "harness": self.harness, "model": self.model,
            "account": self.account, "took_ms": self.took_ms, "tokens": { "in": self.tokens_in, "out": self.tokens_out },
            "asked_again": self.asked_again });
        said["fell_back"] = self.failed().map(|(harness, why)| json!({ "harness": harness, "why": why })).collect();
        said
    }

    /// The line the issue keeps of what `command` took and found (`what`),
    /// and of each `role` that failed before the one that `did` it.
    pub fn cost(&self, command: &str, role: &str, did: &str, what: &str) -> String {
        let (on, secs) = (self.account.unwrap_or("the host's own login"), self.took_ms as f64 / 1000.0);
        let (id, tin, tout) = (self.id(), self.tokens_in, self.tokens_out);
        let mut cost = format!("{command}: {id} on {on}, {secs:.1}s, {tin} tokens in, {tout} out; {what}");
        if self.asked_again {
            cost.push_str(&format!(", {AGAIN}"));
        }
        for (harness, why) in self.failed() {
            cost.push_str(&format!("; the {harness} {role} failed first, so {} {did}: {why}", self.harness));
        }
        cost
    }

    fn failed(&self) -> impl Iterator<Item = (&String, &str)> {
        self.fell_back.iter().map(|(h, why)| (h, why.lines().next().unwrap_or_default()))
    }
}

/// The worker's answer — what was picked, by whom, what it took, and the
/// commands that run the picks and record them, each word put in by
/// `quote`, each taken against `target` when given (a range, `--target`) —
/// and the line its issue keeps of what picking took.
pub fn answer(picked: &Picked, t: &Taken, target: Option<&str>, quote: fn(&str) -> String) -> (Value, String) {
    let on = target.map_or(String::new(), |r| format!(" --target {}", quote(r)));
    let ids = format!("--picker {} --author {}", quote(&t.id()), quote(&t.author));
    let exclusive = "factorium worker exclusive -- slimfit";
    // record-mutants reads the picks' run, which a ratchet's measurement
    // between them would replace: record first, then ratchet.
    let record = format!("{exclusive} record-mutants{on} {ids}");
    let ratchet = format!("{exclusive} ratchet{on}");
    let mut said = t.said("picker");
    let what = match picked {
        Picked::Picks { picks, unlisted } => {
            let names: Vec<String> = picks.iter().map(|(n, _)| quote(n)).collect();
            let whys: Vec<String> = picks.iter().map(|(_, w)| quote(w)).collect();
            let (names, whys) = (names.join(" "), whys.join(" "));
            let run =
                format!("factorium worker exclusive --background -- slimfit check{on} --mutants {names} --why {whys}");
            said["picks"] = picks.iter().map(|(name, why)| json!({ "name": name, "why": why })).collect();
            let loosen = format!("{exclusive} ratchet{on} --loosen survived_mutants --reason \"<why>\"");
            said["next"] = format!(
                "{run}; kill any survivor with a fast test, then run the picks again on the edited tree (the test \
                 drops the picks' measurement, which record-mutants reads): {run}; or loosen it: {loosen}; \
                 then {record}; {ratchet}; commit .slimfit/ with the change"
            )
            .into();
            match unlisted.as_slice() {
                [] => format!("{} picked", picks.len()),
                _ => {
                    said["unlisted"] = unlisted.as_slice().into();
                    format!(
                        "{} picked, {} slimfit does not list dropped: {}",
                        picks.len(),
                        unlisted.len(),
                        unlisted.join(", ")
                    )
                }
            }
        }
        Picked::None(why) => {
            said["none"] = why.as_str().into();
            said["next"] =
                format!("{record} --no-mutants {}; {ratchet}; commit .slimfit/ with the change", quote(why)).into();
            "none picked".into()
        }
    };
    (said, t.cost("pick-mutants", "picker", "picked", &what))
}

/// What the growth reviewer answered, as taken (`slimfit help reviewer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reviewed {
    /// Why the change cannot be smaller.
    AsIs(String),
    /// What to cut: each place, and what to reuse, delete or simplify.
    Cut(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewSaid {
    as_is: Option<String>,
    cut: Option<String>,
}

/// The one form the growth reviewer's answer takes.
pub const REVIEW_FORM: &str = "{\"as_is\": \"<one line of why the change cannot be smaller>\"}, or \
                               {\"cut\": \"<one line naming each place to cut, by file, and what to reuse, delete or simplify>\"}.";

/// The question the growth reviewer is asked: `goal` (`slimfit help reviewer`),
/// the one form its answer takes, then the change's `diff`, as [`fitted`].
pub fn review_question(goal: &str, diff: &str) -> String {
    let ask = |diff: &str| format!("{goal}\n\n{}\n# The diff\n\n```diff\n{diff}\n```\n", how(REVIEW_FORM));
    ask(&fitted(diff, &Value::Null, ask("").len()))
}

/// The growth reviewer's answer `text`: its one JSON object (fenced or not),
/// one verdict of one line; or why it is not taken, in one line, without the text.
pub fn read_review(text: &str) -> Result<Reviewed, String> {
    let said: ReviewSaid = object(text, "reviewer")?;
    let one_line = |s: &String| !s.trim().is_empty() && !s.contains('\n');
    match (said.as_is, said.cut) {
        (Some(why), None) if one_line(&why) => Ok(Reviewed::AsIs(why.trim().into())),
        (None, Some(what)) if one_line(&what) => Ok(Reviewed::Cut(what.trim().into())),
        _ => Err("the reviewer answered neither one line of as_is nor one line of cut".into()),
    }
}

/// The worker's answer to `review-growth` and the line its issue keeps.
pub fn review_answer(reviewed: &Reviewed, serves: &str, t: &Taken, quote: fn(&str) -> String) -> (Value, String) {
    let (field, verdict, first, flags) = match reviewed {
        Reviewed::AsIs(why) => ("as_is", why, "", format!("--as-is {}", quote(why))),
        Reviewed::Cut(what) => (
            "cut",
            what,
            "make the cuts, or answer each with why not; if the change still adds more than the allowance, ",
            format!("--cut {} --answer \"<what you did, or why not>\"", quote(what)),
        ),
    };
    let mut said = t.said("reviewer");
    said[field] = verdict.as_str().into();
    said["next"] = format!(
        "{first}slimfit record-growth --serves {} --considered \"<the code you weighed reusing \
         or deleting>\" {flags} --reviewer {} --author {}; commit .slimfit/ with the change",
        quote(serves),
        quote(&t.id()),
        quote(&t.author)
    )
    .into();
    (said, t.cost("review-growth", "reviewer", "reviewed", &field.replace('_', "-")))
}

/// Why `worker done` is refused (`growth_unrecorded`), of what `slimfit check
/// --growth` answered: the change owes a growth record. `None` when it owes
/// none, or the answer says nothing of it (an older slimfit's): the gate's
/// own `check` still holds it.
pub fn growth_unrecorded(answer: &Value) -> Option<String> {
    if answer["owed"] != true {
        return None;
    }
    let (growth, allowance) = (&answer["growth"], &answer["allowance"]);
    let fix = answer["fix"].as_str().unwrap_or("have a second agent judge the growth, then `slimfit record-growth`");
    Some(format!(
        "your change adds {growth} source lines net, past slimfit's growth_allowance of {allowance}, with no complete \
         growth record: its landing's gate would fail on `unrecorded_growth`. slimfit's fix: {fix}. Here the second \
         agent is `factorium worker review-growth`; commit the record, then run done again"
    ))
}
