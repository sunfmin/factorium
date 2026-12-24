//! A worker's mutants are picked, and its growth judged, by a second agent factorium starts: a
//! fresh session asked headless, not the worker's, on another harness of the
//! kit where one can be asked, given slimfit's goal, the change's diff and
//! slimfit's candidates and nothing of the worker's. What it took is kept on
//! the issue; a picker that fails, passes its bound or answers off the form
//! is refused, and nothing is kept of it.

use factorium::host::Host;
use factorium_harness::{Asked, Harness};
use factorium_host::fork::Alone as _;
use serde_json::{Value, json};

use crate::fixture::{World, id, refused, worktree};

const GOAL: &str = "You are given a change's diff and its mutants.";
const KILLS: &str = "src/a.rs:1:9: replace == with != in a";
/// As the question holds a listing: compact JSON.
const LISTING: &str = r#"{"candidates":{"rust":[{"name":"src/a.rs:1:9: replace == with != in a"}]}}"#;

fn answered(text: &str) -> Asked {
    Asked { session: "s-1".into(), model: "claude-opus-5-5".into(), text: text.into(), tokens_in: 1200, tokens_out: 80 }
}

/// A checkout `web` whose kit is `first` then the stand-in Claude Code
/// picker, which runs `then` and answers `text`; a worker on issue 1, on
/// the kit's first harness, that changed `a.rs`. Answers the world, the
/// worker and the picker.
async fn changed(first: Option<&str>, then: &str, text: &str) -> (World, Value, crate::fixture::Picker) {
    let w = World::new();
    w.checkout("web").await;
    w.slimfit(GOAL, LISTING);
    let picker = w.picker(Harness::ClaudeCode, then, &answered(text));
    let claude = format!("claude-code={}", picker.program.display());
    let kit: Vec<String> = first.map(String::from).into_iter().chain([claude]).collect();
    w.kit_of(&kit).await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    w.tick().await;
    // The worker's own secrets file, which its terminal's shell reads and removes.
    let _ = std::fs::remove_dir_all(w.data().secrets());
    let wk = crate::fixture::worker(&w.app).await;
    w.commit(&worktree(&wk), "a.rs", "fn a(x: u8) -> bool { x == 1 }\n");
    (w, wk, picker)
}

/// Whether the installed slimfit takes each slimfit command `next` names:
/// each is run with `--help` after its words, which slimfit answers only
/// once every flag before it parses (a flag it does not take is refused,
/// exit 2), so `next` cannot drift from slimfit's flags unseen. slimfit
/// ships for macOS only (.github/workflows/gate.yml): elsewhere, unchecked.
fn slimfit_takes(next: &str) {
    if cfg!(not(target_os = "macos")) {
        return;
    }
    let commands: Vec<&str> = next
        .split("; ")
        .flat_map(|p| p.split("), then "))
        .filter_map(|p| p.find("slimfit ").map(|at| &p[at..]))
        .collect();
    assert!(!commands.is_empty(), "no slimfit command in {next}");
    for command in commands {
        let line = format!("{command} --help");
        let out = std::process::Command::new("sh").args(["-c", &line]).output_alone().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "slimfit refuses `{line}`: {said}{}", String::from_utf8_lossy(&out.stderr));
    }
}

/// The comments on issue 1 by factorium.
async fn kept(w: &World) -> Vec<Value> {
    let shown = w.app.issue_show("web", 1).await.unwrap();
    shown["comments"].as_array().unwrap().iter().filter(|c| c["by"] == "factorium").cloned().collect()
}

/// Whether no secrets file is left where factorium writes them.
fn no_secrets_left(w: &World) -> bool {
    std::fs::read_dir(w.data().secrets()).map_or(true, |mut d| d.next().is_none())
}

#[tokio::test]
async fn a_worker_s_mutants_are_picked_by_a_fresh_session_on_the_kit_s_other_harness() {
    let picks = r#"{"picks": [{"name": "src/a.rs:1:9: replace == with != in a", "why": "the one decision"}]}"#;
    let cases = [Some("pi=pi"), None];
    crate::fixture::each(&cases, |first| async move {
        let (w, wk, picker) = changed(*first, "", picks).await;
        let on = if first.is_some() { "pi" } else { "claude-code" };
        assert_eq!(wk["harness"], on);
        // Its picker runs on the account stablehand picks, its secret by a file.
        let (account, token) = if first.is_some() { ("claude-code", "sk-own") } else { ("team", "sk-it's") };
        if first.is_none() {
            let mut books = w.host.programs.stablehand.lock().unwrap();
            books.accounts.get_mut("claude-code").unwrap().off = true;
            books.portable("team", "claude-code", "sk-it's");
        }
        let answer = w.app.worker_pick_mutants(id(&wk), None).await.unwrap();

        // Run on Claude Code: the other harness, or the worker's own anew.
        let picker_id = "claude-code:s-1:claude-opus-5-5";
        assert_eq!(answer["picker"], picker_id, "{answer}");
        assert_eq!(answer["author"], format!("{on}:{}:default", id(&wk)));
        assert_eq!(answer["picks"], json!([{ "name": KILLS, "why": "the one decision" }]));
        assert_eq!(answer["tokens"], json!({ "in": 1200, "out": 80 }));
        let next = answer["next"].as_str().unwrap();
        slimfit_takes(next);
        assert!(next.contains(&format!("slimfit check --mutants '{KILLS}' --why 'the one decision'")), "{next}");
        assert!(
            next.contains(&format!(
                "slimfit record-mutants --picker '{picker_id}' --author '{author}'; factorium worker exclusive -- slimfit ratchet; commit",
                author = answer["author"].as_str().unwrap()
            )),
            "{next}"
        );
        assert!(
            next.contains("or loosen it: factorium worker exclusive -- slimfit ratchet --loosen survived_mutants"),
            "{next}"
        );
        // A test that kills a survivor edits the tree, which drops the
        // picks' measurement: the same run goes again before the record.
        let run = format!(
            "factorium worker exclusive --background -- slimfit check --mutants '{KILLS}' --why 'the one decision'"
        );
        assert!(next.contains(&format!("kill any survivor with a fast test, then run the picks again on the edited tree (the test drops the picks' measurement, which record-mutants reads): {run}; or loosen")), "{next}");

        // Asked the goal, the candidates, how to answer, then the diff, headless, with
        // nothing of the worker's session in its environment.
        let (asked, args, env) = picker.asked();
        assert!(asked.starts_with(GOAL), "{asked}");
        assert!(asked.contains("+fn a(x: u8) -> bool { x == 1 }") && asked.contains(LISTING), "{asked}");
        let (cands, how, diff) = (
            asked.find("# The candidates").unwrap(),
            asked.find("# How to answer").unwrap(),
            asked.find("# The diff").unwrap(),
        );
        assert!(cands < how && how < diff, "candidates and answer format precede diff: {asked}");
        assert!(args.lines().any(|a| a == "-p"), "{args}");
        let names: Vec<&str> = env.lines().filter_map(|l| l.split_once('=')).map(|(n, _)| n).collect();
        let theirs = ["HOME", "PATH", "PWD", "SHLVL", "_", "OLDPWD", "CLAUDE_CODE_OAUTH_TOKEN"];
        assert!(env.contains(&format!("CLAUDE_CODE_OAUTH_TOKEN={token}\n")), "{env}");
        assert!(!args.contains("sk-"), "{args}");
        assert!(names.iter().all(|n| theirs.contains(n)), "only its home and PATH: {names:?}");
        assert!(no_secrets_left(&w), "no secrets file outlives the ask");

        let kept = kept(&w).await;
        assert_eq!(kept.len(), 1, "{kept:?}");
        let text = kept[0]["text"].as_str().unwrap();
        assert!(text.starts_with(&format!("pick-mutants: {picker_id} on {account}, ")), "{text}");
        let secs = answer["took_ms"].as_u64().unwrap() as f64 / 1000.0;
        assert!(text.ends_with(&format!(", {secs:.1}s, 1200 tokens in, 80 out; 1 picked")), "{text}");
    });
}

/// A promotion's mutants issue: the change is the range since a base, given.
#[tokio::test]
async fn picked_against_a_target_the_diff_listing_and_commands_are_of_the_range_since_it() {
    let picks = r#"{"picks": [{"name": "src/a.rs:1:9: replace == with != in a", "why": "the one decision"}]}"#;
    let (w, wk, picker) = changed(None, "", picks).await;
    let tree = worktree(&wk);
    let base = w.git(&tree, &["rev-parse", "HEAD~1"]).unwrap();
    let base = base.trim();
    w.commit(&tree, "b.rs", "fn b() {}\n");
    let answer = w.app.worker_pick_mutants(id(&wk), Some(base)).await.unwrap();
    let next = answer["next"].as_str().unwrap();
    slimfit_takes(next);
    assert!(next.contains(&format!("slimfit check --target '{base}' --mutants '{KILLS}'")), "{next}");
    assert!(next.contains(&format!("slimfit record-mutants --target '{base}' --picker")), "{next}");
    assert!(
        next.contains(&format!("'; factorium worker exclusive -- slimfit ratchet --target '{base}'; commit")),
        "{next}"
    );
    let ran = w.host.ran.lock().unwrap().join("\n");
    assert!(ran.contains(&format!("--mutants --target {base}")), "{ran}");
    let (asked, _, _) = picker.asked();
    assert!(asked.contains("+fn a(x: u8)") && asked.contains("+fn b() {}"), "the range's diff: {asked}");
}

#[tokio::test]
async fn a_picker_that_says_none_is_worth_one_answers_the_record_of_that() {
    let none = format!("```json\n{{\"none\": \"only a log line\", \"likeliest\": \"{KILLS}\"}}\n```");
    let (w, wk, _) = changed(None, "", &none).await;
    let answer = w.app.worker_pick_mutants(id(&wk), None).await.unwrap();
    assert_eq!(answer["none"], "only a log line");
    let next = answer["next"].as_str().unwrap();
    assert!(next.contains("--no-mutants 'only a log line'"), "{answer}");
    slimfit_takes(next);
}

#[tokio::test]
async fn a_change_slimfit_lists_no_candidates_of_starts_no_picker_and_records_none_with_why() {
    // A change of tests and config alone, as slimfit answers it: no
    // candidate, no source line added, no test removed.
    let none = r#"{"candidates": {"rust": []}, "landing": {"lines": 0}, "next": "n"}"#;
    let removed_elsewhere = r#"{"candidates": {"rust": []}, "landing": {"lines": 0, "removed_tests": {"rust": []}}}"#;
    let cases = [none, removed_elsewhere];
    crate::fixture::each(&cases, |listing| async move {
        let w = World::new();
        w.checkout("web").await;
        w.slimfit(GOAL, listing);
        let picker = w.picker(Harness::ClaudeCode, "", &answered(PICKS));
        w.kit_of(&[format!("claude-code={}", picker.program.display())]).await;
        w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
        w.tick().await;
        let wk = crate::fixture::worker(&w.app).await;
        w.commit(&worktree(&wk), "a_test.rs", "#[test]\nfn a() {}\n");
        w.commit(&worktree(&wk), "slimfit.toml", "[check]\n");
        let answer = w.app.worker_pick_mutants(id(&wk), None).await.unwrap();

        assert_eq!(answer["none"], "slimfit lists no candidates", "{answer}");
        assert_eq!(answer["picker"], Value::Null, "nothing pretends a second agent judged it: {answer}");
        assert_eq!(answer["author"], format!("claude-code:{}:default", id(&wk)));
        let next = answer["next"].as_str().unwrap();
        slimfit_takes(next);
        assert!(next.contains("slimfit ratchet;") && !next.contains("--picker"), "{next}");
        assert_eq!(picker.asked(), Default::default(), "no session was started");
        let kept = kept(&w).await;
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0]["text"], "pick-mutants: no picker asked; slimfit lists no candidates");

        // Nothing more to record: the change lands, its gate green.
        w.app.worker_done(id(&wk), None).await.unwrap();
        let tick = w.tick().await;
        assert!(tick.landed.iter().any(|l| l["landed"] == "web#1"), "{tick:?}");
    });
}

#[tokio::test]
async fn a_change_that_adds_source_lines_slimfit_lists_no_candidates_of_has_its_picker_say_why_none() {
    // factorium#246: one added line (a `+ use<>` bound) whose listing is
    // empty, as slimfit answers it without its landing, and with; a removed
    // test; and slimfit's refusal that the tool listed none (slimfit#77).
    let refused = r#"{"error": [{"fault": "suite rust: its mutation tool listed no mutants of the change; the command's log ends:\n INFO No mutants to filter", "fix": "f"}]}"#;
    let cases = [
        r#"{"candidates": {"rust": []}, "next": "n"}"#,
        r#"{"candidates": {"rust": []}, "landing": {"lines": 1}}"#,
        r#"{"candidates": {"rust": []}, "landing": {"lines": 0, "removed_tests": {"rust": ["a.rs:1: a"]}}}"#,
        refused,
    ];
    crate::fixture::each(&cases, |listing| async move {
        let none = r#"{"none": "a bound on a return type: nothing a mutant can flip"}"#;
        let (w, wk, picker) = changed(None, "", none).await;
        w.slimfit(GOAL, listing);
        let answer = w.app.worker_pick_mutants(id(&wk), None).await.unwrap();

        // Asked the goal, the diff and what slimfit listed.
        let (asked, _, _) = picker.asked();
        assert!(asked.starts_with(GOAL) && asked.contains("+fn a(x: u8)"), "{asked}");
        let compact = serde_json::from_str::<Value>(listing).unwrap().to_string();
        assert!(asked.contains(&compact), "the listing, compact: {asked}");
        // The record the gate holds: a none with why, naming a picker other than the author.
        let (picker_id, author) = ("claude-code:s-1:claude-opus-5-5", format!("claude-code:{}:default", id(&wk)));
        assert_eq!((answer["picker"].as_str(), answer["author"].as_str()), (Some(picker_id), Some(author.as_str())));
        assert_ne!(picker_id, author);
        let next = answer["next"].as_str().unwrap();
        slimfit_takes(next);
        let ratchet = format!(
            "slimfit record-mutants --picker '{picker_id}' --author '{author}' --no-mutants 'a bound on a return type: nothing a mutant can flip'; factorium worker exclusive -- slimfit ratchet; commit"
        );
        assert!(next.contains(&ratchet), "{next}");
        let kept = kept(&w).await;
        assert!(kept[0]["text"].as_str().unwrap().ends_with("; none picked"), "{kept:?}");
    });
}

#[tokio::test]
async fn a_listing_slimfit_refuses_otherwise_is_refused_and_no_picker_is_asked() {
    let (w, wk, picker) = changed(None, "", PICKS).await;
    w.slimfit(GOAL, r#"{"error": [{"fault": "no target found", "fix": "f"}]}"#);
    refused(w.app.worker_pick_mutants(id(&wk), None).await, "slimfit");
    assert_eq!(picker.asked(), Default::default());
    assert_eq!(kept(&w).await, Vec::<Value>::new());
}

#[tokio::test]
async fn a_picker_that_fails_passes_its_bound_or_answers_off_the_form_is_refused_and_nothing_is_kept() {
    let bad = |name: &str| format!(r#"{{"picks": [{{"name": "{name}", "why": "w"}}]}}"#);
    let six: Vec<String> = (0..6).map(|_| format!(r#"{{"name": "{KILLS}", "why": "w"}}"#)).collect();
    let cases: Vec<(String, String, &str)> = vec![
        ("exit 3".into(), bad(KILLS), "picker_failed"),
        ("sleep 30".into(), bad(KILLS), "picker_timed_out"),
        (String::new(), bad("src/a.rs:9:9: not listed"), "picker_answer"),
        (String::new(), format!(r#"{{"picks": [{}]}}"#, six.join(",")), "picker_answer"),
        (String::new(), r#"{"picks": [], "none": "two\nlines"}"#.into(), "picker_answer"),
        // A none that names no listed candidate: its picker may have seen none of them.
        (String::new(), r#"{"none": "no candidates were provided"}"#.into(), "picker_answer"),
        (String::new(), r#"{"none": "w", "likeliest": "src/a.rs:9:9: not listed"}"#.into(), "picker_answer"),
        (String::new(), "I would pick the comparison.".into(), "picker_answer"),
        (String::new(), format!(r#"{{"picks": [{{"name": "{KILLS}", "why": " "}}]}}"#), "picker_answer"),
        (String::new(), "} I would pick { nothing".into(), "picker_answer"),
    ];
    crate::fixture::each(&cases, |(then, text, code)| async move {
        let (w, wk, _) = changed(None, then, text).await;
        w.host.programs.stablehand.lock().unwrap().portable("team", "claude-code", "sk-1");
        // Only the one that is to pass its bound has one a loaded host's shell could pass too.
        if *code == "picker_timed_out" {
            w.app.settings_set(Some("pick_bound"), Some(1)).await.unwrap();
        }
        refused(w.app.worker_pick_mutants(id(&wk), None).await, code);
        assert_eq!(kept(&w).await, Vec::<Value>::new(), "{code}: nothing is kept of it");
        assert!(no_secrets_left(&w), "{code}: no secrets file outlives the ask");
        assert!(!worktree(&wk).join(".slimfit").exists(), "{code}");
    });
}

#[tokio::test]
async fn on_a_grouped_listing_a_pick_slimfit_lists_only_under_its_function_is_taken() {
    // slimfit#99: past its budget a listing spells out some candidates of
    // each function; `--function` lists one function's in full.
    const ALSO: &str = "src/a.rs:1:22: replace a -> bool with true";
    let grouped = json!({
        "candidates": {"rust": [{"name": KILLS, "file": "src/a.rs", "function": "a"}]},
        "functions": {"rust": [{"file": "src/a.rs", "function": "a", "mutants": 2, "removed": []},
                               {"file": "src/b.rs", "function": "b", "mutants": 1, "removed": []}]},
        "removed_tests": {"rust": []}
    });
    let full = json!({"candidates": {"rust": [{"name": KILLS}, {"name": ALSO}]}});
    let pick = |name: &str| format!(r#"{{"picks": [{{"name": "{name}", "why": "w"}}]}}"#);
    let cases = [(ALSO, true), (KILLS, true), ("src/a.rs:9:9: not listed", false)];
    crate::fixture::each(&cases, |(name, taken)| {
        let (grouped, full, text) = (grouped.to_string(), full.to_string(), pick(name));
        async move {
            let (w, wk, picker) = changed(None, "", &text).await;
            w.host.programs.stablehand.lock().unwrap().portable("team", "claude-code", "sk-1");
            let dir = worktree(&wk).display().to_string();
            {
                let said = &mut w.host.programs.slimfit.lock().unwrap().answers;
                said.insert("check".into(), grouped.clone());
                // Only the function the pick's file holds is asked for.
                said.insert(format!("check --repo {dir} --mutants --function src/a.rs: a"), full);
            }
            let answer = w.app.worker_pick_mutants(id(&wk), None).await;
            if *taken {
                assert_eq!(answer.unwrap()["picks"], json!([{ "name": name, "why": "w" }]));
            } else {
                refused(answer, "picker_answer");
            }
            // A pick the listing spells out asks slimfit for no function's.
            let asked = w.host.ran.lock().unwrap().iter().any(|r| r.contains("--function"));
            assert_eq!(asked, *name != KILLS, "{name}");
            // The prompt keeps the grouped listing as slimfit gave it.
            assert!(picker.asked().0.contains(&grouped), "{name}");
        }
    });
}

/// Recorded data a change adds is no reason a second agent cannot be asked:
/// past what a question holds, the largest files' diffs are left out, each
/// still named, those that hold candidates last.
#[tokio::test]
async fn a_diff_past_what_a_question_holds_leaves_out_its_largest_files_those_with_candidates_last() {
    let lines = |word: &str, bytes: usize| format!("{word}\n").repeat(bytes / (word.len() + 1));
    let cases = ["picker", "reviewer"];
    crate::fixture::each(&cases, |role| async move {
        let none = format!(r#"{{"none": "w", "likeliest": "{KILLS}"}}"#);
        let (w, wk, agent) = changed(None, "", if *role == "picker" { &none } else { AS_IS }).await;
        let listing = json!({"candidates": {"rust": [{"name": KILLS, "file": "big.rs"}]}}).to_string();
        w.slimfit(GOAL, &listing);
        w.host.programs.slimfit.lock().unwrap().answers.insert("help reviewer".into(), REVIEW_GOAL.into());
        let tree = worktree(&wk);
        w.commit(&tree, "big.rs", &lines("// source", 80_000));
        w.commit(&tree, "corpus.json", &lines("recorded", 600_000));
        w.commit(&tree, "more.json", &lines("sampled", 60_000));
        match *role {
            "picker" => w.app.worker_pick_mutants(id(&wk), None).await,
            _ => w.app.worker_review_growth(id(&wk)).await,
        }
        .unwrap();

        let (asked, _, _) = agent.asked();
        assert!(asked.len() < 180_000, "{role}: {} bytes", asked.len());
        let (how, diff) = (asked.find("# How to answer").unwrap(), asked.find("# The diff").unwrap());
        assert!(how < diff, "{role}: answer format precedes diff");
        if *role == "picker" {
            assert!(asked.find("# The candidates").unwrap() < how, "candidates precede answer format");
        }
        assert!(asked.contains("+fn a(x: u8) -> bool { x == 1 }"), "{role}: a small file is whole");
        // The picker keeps the file its candidate is in, though the larger; the reviewer has no candidates.
        let (kept, out) = if *role == "picker" { ("+// source", "more.json") } else { ("+sampled", "big.rs") };
        assert!(asked.contains(kept) && !asked.contains("+recorded"), "{role}");
        for file in ["corpus.json", out] {
            let named = format!("diff --git a/{file} b/{file}\n(left out for its size: ");
            assert!(asked.contains(&named), "{role}: {file} is named");
        }
        assert_eq!(asked.matches("(left out for its size: ").count(), 2, "{role}: no more than must be");
        assert_eq!(asked.contains(&listing), *role == "picker");
    });
}

#[tokio::test]
async fn no_account_of_an_engine_that_can_be_asked_refuses_to_pick() {
    let w = World::new();
    let wk = w.working("pi=pi", "t").await;
    w.slimfit(GOAL, LISTING);
    let none = w.app.worker_pick_mutants(id(&wk), None).await.unwrap_err();
    assert_eq!(none.code, "no_harness");
    let why = "no harness that can pick mutants: stablehand picks none (no agy account is kept";
    assert!(none.message.starts_with(why), "{none}");
}

const PICKS: &str = r#"{"picks": [{"name": "src/a.rs:1:9: replace == with != in a", "why": "the one decision"}]}"#;

/// A checkout `web` whose kit is the stand-in Claude Code picker, answering
/// `claude_says`, then a stand-in of `other` on `model`, which runs `then`
/// and answers `picks` as that harness does; slimfit's reviewer goal
/// [`REVIEW_GOAL`]; the host user logged in to
/// `other`; a worker on Claude Code that changed `a.rs`.
async fn beside(
    other: Harness,
    model: &str,
    then: &str,
    picks: &str,
    claude_says: &str,
) -> (World, Value, crate::fixture::Picker) {
    let w = World::new();
    w.checkout("web").await;
    w.slimfit(GOAL, LISTING);
    let claude = w.picker(Harness::ClaudeCode, "", &answered(claude_says));
    w.host.programs.slimfit.lock().unwrap().answers.insert("help reviewer".into(), REVIEW_GOAL.into());
    let theirs =
        Asked { session: "t-1".into(), model: model.into(), text: picks.into(), tokens_in: 900, tokens_out: 40 };
    let picker = w.picker(other, then, &theirs);
    let login = match other {
        Harness::Agy => w.host.home().join(".gemini/antigravity-cli/antigravity-oauth-token"),
        _ => w.host.home().join(format!(".{}", other.key())).join("auth.json"),
    };
    std::fs::create_dir_all(login.parent().unwrap()).unwrap();
    std::fs::write(&login, "{}").unwrap();
    let kit = [
        format!("claude-code={}@claude-opus-5-5", claude.program.display()),
        format!("{}={}@{model}", other.key(), picker.program.display()),
    ];
    w.kit_of(&kit).await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    w.tick().await;
    // The worker's own secrets file, which its terminal's shell reads and removes.
    let _ = std::fs::remove_dir_all(w.data().secrets());
    let wk = crate::fixture::worker(&w.app).await;
    w.commit(&worktree(&wk), "a.rs", "fn a(x: u8) -> bool { x == 1 }\n");
    (w, wk, picker)
}

#[tokio::test]
async fn an_opus_worker_s_mutants_are_picked_on_codex_grok_or_agy_and_the_record_names_it_and_its_model() {
    let cases = [
        (Harness::Codex, "gpt-6.2-sol", "CODEX_HOME"),
        (Harness::Grok, "grok-4.7-build", "GROK_HOME"),
        (Harness::Agy, "gemini-4-neon-high", "HOME"),
    ];
    crate::fixture::each(&cases, |(other, model, user_dir)| async move {
        let keychain = cfg!(target_os = "macos") && *other == Harness::Agy;
        let check = if keychain {
            r#"default=$(/usr/bin/security default-keychain | cut -d '"' -f 2)
               test "$default" -ef "$HOME/Library/Keychains/login.keychain-db" || exit 1"#
        } else {
            ""
        };
        let (w, wk, picker) = beside(*other, model, check, PICKS, PICKS).await;
        assert_eq!(wk["harness"], "claude-code");
        let answer = w.app.worker_pick_mutants(id(&wk), None).await.unwrap();

        let picker_id = format!("{}:t-1:{model}", other.key());
        assert_eq!(answer["picker"], picker_id, "{answer}");
        assert_eq!((answer["harness"].as_str(), answer["model"].as_str()), (Some(other.key()), Some(*model)));
        assert_eq!(answer["author"], format!("claude-code:{}:claude-opus-5-5", id(&wk)));
        assert_eq!(answer["fell_back"], json!([]));
        assert_eq!(answer["tokens"], json!({ "in": 900, "out": 40 }));

        // Asked on stdin, in a user directory of its own holding its login
        // and nothing of the host's, with nothing of the worker's session.
        let (asked, _, env) = picker.asked();
        assert!(asked.starts_with(GOAL) && asked.contains(LISTING), "{asked}");
        let names: Vec<&str> = env.lines().filter_map(|l| l.split_once('=')).map(|(n, _)| n).collect();
        let theirs = ["HOME", "PATH", "PWD", "SHLVL", "_", "OLDPWD", user_dir];
        assert!(names.iter().all(|n| theirs.contains(n)), "{names:?}");
        let mut held: Vec<String> = picker.user_dir().lines().map(String::from).collect();
        if keychain {
            // security may leave a lock file and a preference for the default.
            held.retain(|p| {
                !p.starts_with("Library/Keychains/.fl") && p != "Library/Preferences/com.apple.security.plist"
            });
            assert_eq!(held.pop().as_deref(), Some("Library/Keychains/login.keychain-db"));
        }
        let expected: Vec<&str> = match other {
            Harness::Grok => vec!["auth.json", "config.toml"],
            Harness::Agy => {
                vec![".gemini/antigravity-cli/antigravity-oauth-token", ".gemini/config/agents/factorium-ask.md"]
            }
            _ => vec!["auth.json"],
        };
        assert_eq!(held, expected);

        let kept = kept(&w).await;
        assert!(kept[0]["text"].as_str().unwrap().starts_with(&format!("pick-mutants: {picker_id} on ")), "{kept:?}");
    });
}

#[tokio::test]
async fn a_picker_on_another_harness_that_fails_hands_the_pick_to_claude_code_and_the_record_says_so() {
    let cases = [("exit 3", PICKS), ("", "You have hit your usage limit.")];
    crate::fixture::each(&cases, |(then, said)| async move {
        let (w, wk, _) = beside(Harness::Codex, "gpt-6.2-sol", then, said, PICKS).await;
        let answer = w.app.worker_pick_mutants(id(&wk), None).await.unwrap();

        assert_eq!(answer["picker"], "claude-code:s-1:claude-opus-5-5", "{answer}");
        let fell = answer["fell_back"].as_array().unwrap();
        assert_eq!(fell.len(), 1, "{answer}");
        assert_eq!(fell[0]["harness"], "codex");
        assert!(!fell[0]["why"].as_str().unwrap().is_empty(), "{answer}");
        let kept = kept(&w).await;
        let text = kept[0]["text"].as_str().unwrap();
        assert!(text.contains("; the codex picker failed first, so claude-code picked: "), "{text}");
    });
}

/// stablehand picks none of the other harnesses: the worker's own picks, a
/// new session; none of either, and the pick is refused saying why of each.
#[tokio::test]
async fn a_picker_stablehand_picks_none_of_the_other_harnesses_for_runs_on_the_worker_s_own() {
    let (w, wk, _) = beside(Harness::Codex, "gpt-6.2-sol", "", PICKS, PICKS).await;
    w.host.programs.stablehand.lock().unwrap().accounts.get_mut("codex").unwrap().off = true;
    let answer = w.app.worker_pick_mutants(id(&wk), None).await.unwrap();
    assert_eq!(answer["picker"], "claude-code:s-1:claude-opus-5-5", "{answer}");
    assert!(answer["fell_back"].as_array().is_none_or(|f| f.is_empty()), "none failed: {answer}");

    w.host.programs.stablehand.lock().unwrap().accounts.get_mut("claude-code").unwrap().off = true;
    let none = w.app.worker_pick_mutants(id(&wk), None).await.unwrap_err();
    let why = none.message.as_str();
    assert!(why.starts_with("no harness that can pick mutants: stablehand picks none"), "{why}");
    assert_eq!(why.matches("stablehand picks none").count(), 2, "one for codex, one for claude-code: {why}");
}

const REVIEW_GOAL: &str = "You are given a change's diff, nothing else.";
const AS_IS: &str = r#"{"as_is": "a new function nothing else does"}"#;

#[tokio::test]
async fn a_worker_s_growth_is_judged_on_the_kit_s_other_harness_and_the_record_names_it() {
    let (w, wk, reviewer) = beside(Harness::Codex, "gpt-6.2-sol", "", AS_IS, PICKS).await;
    let answer = w.app.worker_review_growth(id(&wk)).await.unwrap();

    let (reviewer_id, author) = ("codex:t-1:gpt-6.2-sol", format!("claude-code:{}:claude-opus-5-5", id(&wk)));
    assert_eq!(answer["reviewer"], reviewer_id, "{answer}");
    assert_eq!((answer["harness"].as_str(), answer["model"].as_str()), (Some("codex"), Some("gpt-6.2-sol")));
    assert_eq!(answer["as_is"], "a new function nothing else does");
    assert_eq!(answer["fell_back"], json!([]));
    // The command that writes the growth record names the reviewer, its harness and model, and the issue.
    let next = answer["next"].as_str().unwrap();
    slimfit_takes(next);
    let ids = format!("--as-is 'a new function nothing else does' --reviewer '{reviewer_id}' --author '{author}'");
    assert!(next.starts_with("slimfit record-growth --serves 'web#1' --considered ") && next.contains(&ids), "{next}");

    // Given the goal, how to answer and the diff, nothing of slimfit's candidates nor of the worker's.
    let (asked, _, env) = reviewer.asked();
    assert!(asked.starts_with(REVIEW_GOAL) && asked.contains("+fn a(x: u8) -> bool { x == 1 }"), "{asked}");
    assert!(asked.find("# How to answer").unwrap() < asked.find("# The diff").unwrap(), "{asked}");
    assert!(!asked.contains(LISTING), "{asked}");
    let names: Vec<&str> = env.lines().filter_map(|l| l.split_once('=')).map(|(n, _)| n).collect();
    assert!(
        names.iter().all(|n| ["HOME", "PATH", "PWD", "SHLVL", "_", "OLDPWD", "CODEX_HOME"].contains(n)),
        "{names:?}"
    );

    let kept = kept(&w).await;
    let text = kept[0]["text"].as_str().unwrap();
    assert!(text.starts_with(&format!("review-growth: {reviewer_id} on ")), "{text}");
    assert!(text.ends_with(", 900 tokens in, 40 out; as-is"), "{text}");
}

#[tokio::test]
async fn a_reviewer_on_another_harness_that_fails_hands_the_review_to_claude_code_and_the_record_says_so() {
    let cut = r#"{"cut": "a.rs: reuse b instead of a"}"#;
    let cases = [
        ("exit 3", AS_IS),
        ("", "You have hit your usage limit."),
        ("", r#"{"as_is": "two\nlines"}"#),
        ("", r#"{"cut": " "}"#),
    ];
    crate::fixture::each(&cases, |(then, said)| async move {
        let (w, wk, _) = beside(Harness::Codex, "gpt-6.2-sol", then, said, cut).await;
        let answer = w.app.worker_review_growth(id(&wk)).await.unwrap();

        assert_eq!(answer["reviewer"], "claude-code:s-1:claude-opus-5-5", "{answer}");
        assert_eq!(answer["fell_back"].as_array().unwrap()[0]["harness"], "codex", "{answer}");
        assert_eq!(answer["cut"], "a.rs: reuse b instead of a");
        let next = answer["next"].as_str().unwrap();
        slimfit_takes(next);
        assert!(
            next.contains("--cut 'a.rs: reuse b instead of a' --answer ")
                && next.contains("--reviewer 'claude-code:s-1:"),
            "{next}"
        );
        let kept = kept(&w).await;
        let text = kept[0]["text"].as_str().unwrap();
        assert!(text.contains("; cut; the codex reviewer failed first, so claude-code reviewed: "), "{text}");
    });
}

#[tokio::test]
async fn a_review_no_reviewer_answers_as_asked_is_refused_and_nothing_is_kept() {
    let (w, wk, _) = beside(Harness::Codex, "gpt-6.2-sol", "exit 3", AS_IS, "It could be smaller.").await;
    refused(w.app.worker_review_growth(id(&wk)).await, "reviewer_answer");
    assert_eq!(kept(&w).await, Vec::<Value>::new());
}

/// What a stand-in on another harness answers when asked again, as it
/// answered first: `t-1`, on `model`.
fn again(model: &str, text: &str) -> Asked {
    Asked { session: "t-1".into(), model: model.into(), text: text.into(), tokens_in: 300, tokens_out: 20 }
}

#[tokio::test]
async fn a_second_agent_that_answers_prose_is_asked_once_more_and_its_json_then_taken_with_no_fallback() {
    let prose = "I'll read the rest of the candidates first.";
    let cases = ["picker", "reviewer"];
    crate::fixture::each(&cases, |role| async move {
        // Each ask takes 0.3s at least.
        let (w, wk, grok) = beside(Harness::Grok, "grok-4.7-build", "sleep 0.3", prose, PICKS).await;
        let json = if *role == "picker" { PICKS } else { AS_IS };
        grok.then_answers(Harness::Grok, &again("grok-4.7-build", json));
        let began = std::time::Instant::now();
        let answer = match *role {
            "picker" => w.app.worker_pick_mutants(id(&wk), None).await,
            _ => w.app.worker_review_growth(id(&wk)).await,
        }
        .unwrap();
        // Both asks' time, summed: 0.6s at least, and no more than the whole call took.
        let took_ms = answer["took_ms"].as_u64().unwrap();
        assert!(took_ms >= 600 && u128::from(took_ms) <= began.elapsed().as_millis(), "{answer}");

        // Taken of grok, asked again, both asks' tokens counted.
        assert_eq!(answer[*role], "grok:t-1:grok-4.7-build", "{answer}");
        assert_eq!((answer["fell_back"].clone(), answer["asked_again"].clone()), (json!([]), json!(true)));
        assert_eq!(answer["tokens"], json!({ "in": 1200, "out": 60 }));

        // Asked again in the same session: only what was wrong and the one form.
        let (asked, args) = grok.asked_again();
        let wrong = format!("Your answer was not taken: the {role} answered no JSON object.\n\n# How to answer\n\n");
        assert!(asked.starts_with(&wrong) && asked.contains("Answer one JSON object and nothing else: {"), "{asked}");
        assert!(!asked.contains(GOAL) && !asked.contains("+fn a("), "{asked}");
        assert!(args.contains("--resume\nt-1\n"), "{args}");

        let kept = kept(&w).await;
        let text = kept[0]["text"].as_str().unwrap();
        assert!(
            text.contains(", 1200 tokens in, 60 out; ") && text.ends_with(", answered as asked when asked again"),
            "{text}"
        );
    });
}

#[tokio::test]
async fn a_second_agent_that_answers_prose_twice_hands_the_question_to_the_next_harness() {
    let prose = "No mutant is worth running: the diff edits no production code.";
    let off =
        |role: &str| format!("the {role} answered no JSON object; asked again: the {role} answered no JSON object");
    // Its stand-in knows it is run again by `$n`; one that fails then fails the second ask.
    let cases = [
        ("picker", PICKS, "", off("picker")),
        ("reviewer", AS_IS, "", off("reviewer")),
        (
            "picker",
            PICKS,
            "[ -n \"$n\" ] && exit 3",
            "the picker answered no JSON object; asked again: the grok picker exited Some(3)".into(),
        ),
    ];
    crate::fixture::each(&cases, |(role, claude_says, then, twice)| async move {
        let (w, wk, grok) = beside(Harness::Grok, "grok-4.7-build", then, prose, claude_says).await;
        let answer = match *role {
            "picker" => w.app.worker_pick_mutants(id(&wk), None).await,
            _ => w.app.worker_review_growth(id(&wk)).await,
        }
        .unwrap();

        assert!(grok.asked_again().0.starts_with("Your answer was not taken: "), "{:?}", grok.asked_again());
        assert_eq!(answer[*role], "claude-code:s-1:claude-opus-5-5", "{answer}");
        // Claude Code took it at the first ask.
        assert_eq!(answer["asked_again"], false);
        assert!(answer["fell_back"][0]["why"].as_str().unwrap().starts_with(twice.as_str()), "{answer}");
        let kept = kept(&w).await;
        let text = kept[0]["text"].as_str().unwrap();
        let did = if *role == "picker" { "picked" } else { "reviewed" };
        assert!(text.contains(&format!("; the grok {role} failed first, so claude-code {did}: {twice}")), "{text}");
        assert!(!text.contains("when asked again"), "{text}");
    });
}

// truefit's slimfit fault `function-refused`: slimfit refuses the
// `--function` listing a pick is taken against, once the picker answered.
// Its pick is not taken, and, slimfit refusing each picker's alike, the
// question passes to the next harness until none is left: refused with
// slimfit's words, nothing kept, no secrets file left, and no picker's
// answer ever taken against a listing slimfit did not give.
#[tokio::test]
async fn a_function_listing_slimfit_refuses_after_the_pick_is_refused_with_its_words_and_nothing_is_kept() {
    const ALSO: &str = "src/a.rs:1:22: replace a -> bool with true";
    let grouped = json!({
        "candidates": {"rust": [{"name": KILLS, "file": "src/a.rs", "function": "a"}]},
        "functions": {"rust": [{"file": "src/a.rs", "function": "a", "mutants": 2, "removed": []}]},
        "removed_tests": {"rust": []}
    });
    let pick = format!(r#"{{"picks": [{{"name": "{ALSO}", "why": "w"}}]}}"#);
    let (w, wk, grok) = beside(Harness::Grok, "grok-4.7-build", "", &pick, &pick).await;
    w.host.programs.slimfit.lock().unwrap().answers.insert("check".into(), grouped.to_string());
    w.host.programs.fault("function-refused", true);

    let why = w.app.worker_pick_mutants(id(&wk), None).await.unwrap_err();
    assert_eq!(why.code, "picker_answer", "{why}");
    assert!(why.message.contains("its mutation tool listed no mutants of the change"), "{why}");
    // Each picker was asked, and each answer met slimfit's refusal.
    assert!(!grok.asked().0.is_empty(), "the grok picker was asked");
    let functions = w.host.ran.lock().unwrap().iter().filter(|r| r.contains("--function")).count();
    assert!(functions >= 2, "each picker's answer is taken against slimfit: {functions}");
    assert_eq!(kept(&w).await, Vec::<Value>::new(), "nothing is kept of it");
    assert!(no_secrets_left(&w), "no secrets file outlives the ask");
    assert!(!worktree(&wk).join(".slimfit").exists());
}

#[test]
fn a_666kb_multi_file_diff_keeps_its_candidate_file_and_stays_under_the_harness_stdin_cap() {
    use factorium_domain::pick::{question, review_question};

    let candidate_file = "Mac/Packages/OpenHarmonyKit/Sources/OpenHarmonyKit/Desktop.swift";
    let candidate_body = "+func desktopToggle(enabled: Bool) -> Bool { !enabled }\n".repeat(15);
    let candidate_diff =
        format!("diff --git a/{candidate_file} b/{candidate_file}\n@@ -1,0 +1,15 @@\n{candidate_body}");

    let mut diff = String::new();
    let mut non_candidate_sizes = Vec::new();
    for i in 0..32 {
        let path = format!("scripts/file-{i:02}.py");
        let body = format!("+line_{i:02} = 'payload-padding-for-multi-file-diff'\n").repeat(430);
        let section = format!("diff --git a/{path} b/{path}\n@@ -1,0 +1,430 @@\n{body}");
        non_candidate_sizes.push((path, section.len()));
        diff.push_str(&section);
    }
    diff.push_str(&candidate_diff);
    assert!(diff.len() > 666_000, "multi-file diff is over 666 KB: {}", diff.len());

    let listed = json!({
        "candidates": {
            "swift": (1..=6).map(|n| json!({
                "name": format!("{candidate_file}:{n}:1: invert boolean"),
                "file": candidate_file
            })).collect::<Vec<_>>()
        }
    });
    let listing = listed.to_string();
    let goal = "g".repeat(6_000);

    let asked = question(&goal, &diff, &listed);
    assert!(asked.len() < 180_000, "full question stays under 180 KB: {} bytes", asked.len());
    let (cands, how, diff_at) = (
        asked.find("# The candidates").unwrap(),
        asked.find("# How to answer").unwrap(),
        asked.find("# The diff").unwrap(),
    );
    assert!(cands < how && how < diff_at, "candidates and answer format precede diff");
    assert!(asked.contains(&candidate_diff), "candidate-bearing file stays intact");
    assert!(asked.contains(&listing), "full candidates listing stays intact");

    let omitted: usize = non_candidate_sizes
        .iter()
        .filter(|(path, was)| {
            asked.contains(&format!("diff --git a/{path} b/{path}\n(left out for its size: {was} bytes)\n"))
        })
        .count();
    assert!(omitted >= 20, "largest non-candidate files are listed with their byte sizes: {omitted}");

    let reviewed = review_question(&goal, &diff);
    assert!(reviewed.find("# How to answer").unwrap() < reviewed.find("# The diff").unwrap());
    assert!(reviewed.len() < 180_000, "review question stays under 180 KB: {} bytes", reviewed.len());

    // A candidate-bearing file that alone exceeds the budget is omitted only after non-candidate files.
    let huge_candidate = format!("diff --git a/{candidate_file} b/{candidate_file}\n{}", "+x\n".repeat(50_000));
    let fit_huge = question(&goal, &huge_candidate, &listed);
    assert!(fit_huge.contains(&format!("diff --git a/{candidate_file} b/{candidate_file}\n(left out for its size: ")));
    assert!(fit_huge.len() < 180_000);
}

/// A promotion's listing, grouped per function, was 264 KB
/// as slimfit printed it, and with its 96 KB diff the question passed what
/// agy and grok read, both cut inside the listing. The listing goes in
/// compact, whole, and the diff gets what room is left.
#[test]
fn a_listing_of_a_thousand_functions_and_its_diff_fit_one_question_the_listing_whole() {
    use factorium_domain::pick::question;

    let removed: Vec<usize> = (0..11).collect();
    let functions: Vec<Value> = (0..1086)
        .map(|n| json!({ "file": format!("crates/f/src/m{:02}.rs", n % 40), "function": format!("fn_{n}"), "mutants": 4, "removed": removed }))
        .collect();
    let tests: Vec<String> = (0..11).map(|n| format!("crates/f/tests/t.rs:{n}: a_removed_test_{n}")).collect();
    let listed =
        json!({ "candidates": { "rust": [] }, "functions": { "rust": functions }, "removed_tests": { "rust": tests } });
    let pretty = serde_json::to_string_pretty(&listed).unwrap();
    assert!(pretty.len() > 200_000, "as slimfit prints it: {}", pretty.len());
    let diff: String = (0..40)
        .map(|n| format!("diff --git a/crates/f/src/m{n:02}.rs b/crates/f/src/m{n:02}.rs\n{}", "+x\n".repeat(800)))
        .collect();
    assert!(diff.len() > 96_000);

    let asked = question(&"g".repeat(6_000), &diff, &listed);
    assert!(asked.len() < 180_000, "{} bytes", asked.len());
    assert!(asked.contains(&listed.to_string()), "the listing whole");
    assert!(asked.contains("a_removed_test_10") && asked.contains("# How to answer"), "its tail and the form");
    assert!(asked.contains("+x\n") && asked.contains("(left out for its size: "), "as much diff as fits");
}

/// One name slimfit does not list costs a pick list only
/// that name; the listed picks are kept, and the answer and the issue's
/// line name the one dropped.
#[tokio::test]
async fn a_picker_answering_four_listed_names_and_one_unlisted_gets_the_four_kept() {
    let listed: Vec<String> = (1..=4).map(|n| format!("src/a.rs:{n}:9: replace == with != in a")).collect();
    let unlisted = "crates/f/src/notices.rs:418:70: replace >= with > in follow_answers";
    let names: Vec<&str> = listed.iter().map(String::as_str).chain([unlisted]).collect();
    let picks: Vec<Value> = names.iter().map(|n| json!({ "name": n, "why": "w" })).collect();
    let (w, wk, _) = changed(None, "", &json!({ "picks": picks }).to_string()).await;
    let candidates: Vec<Value> = listed.iter().map(|n| json!({ "name": n })).collect();
    w.slimfit(GOAL, &json!({ "candidates": { "rust": candidates } }).to_string());

    let answer = w.app.worker_pick_mutants(id(&wk), None).await.unwrap();
    let kept_picks: Vec<Value> = listed.iter().map(|n| json!({ "name": n, "why": "w" })).collect();
    assert_eq!(answer["picks"], json!(kept_picks), "{answer}");
    assert_eq!(answer["unlisted"], json!([unlisted]), "{answer}");
    assert_eq!(answer["asked_again"], false, "taken at the first ask: {answer}");
    let next = answer["next"].as_str().unwrap();
    assert!(!next.contains(unlisted), "{next}");
    slimfit_takes(next);
    let kept = kept(&w).await;
    let text = kept[0]["text"].as_str().unwrap();
    assert!(text.contains(&format!("4 picked, 1 slimfit does not list dropped: {unlisted}")), "{text}");
}

/// A picker whose input reached it cut says so in its none;
/// that none judges no candidate, so it is not taken: asked again, then the
/// next harness asked, never recorded as none.
#[tokio::test]
async fn a_picker_answering_none_because_its_input_was_missing_is_not_recorded_as_none() {
    let missing = format!(
        r#"{{"none": "Input was truncated before the diff, removed_tests, and remaining candidate names", "likeliest": "{KILLS}"}}"#
    );
    let (w, wk, agy) = beside(Harness::Agy, "gemini-4-neon-high", "", &missing, PICKS).await;
    let answer = w.app.worker_pick_mutants(id(&wk), None).await.unwrap();

    assert!(answer.get("none").is_none(), "{answer}");
    assert_eq!(answer["picker"], "claude-code:s-1:claude-opus-5-5", "{answer}");
    let why = answer["fell_back"][0]["why"].as_str().unwrap();
    assert!(why.starts_with("the picker answered none because its input was missing"), "{why}");
    // Asked again first, in the same session, as for no JSON.
    assert!(
        agy.asked_again().0.starts_with("Your answer was not taken: the picker answered none because"),
        "{:?}",
        agy.asked_again()
    );
}
