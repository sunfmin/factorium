//! A fit configured at a repo's root and never run by the gate factorium
//! runs for it checks nothing: doctor finds it, `checkout add` warns of it,
//! and `checkout show` says, for each fit, where its gate runs it or why the
//! repo leaves it out. truefit's check is `truefit check`; a gate still on
//! `truefit contract` runs its older, narrower check, which doctor names
//! without starting the watch.

use factorium_domain::declared::FITS;
use factorium_harness::RULES;
use serde_json::{Value, json};

use crate::fixture::{CLAUDE, World};

/// Commits each of `files` (path, text) to `web`'s base by hand.
fn base_holds(w: &World, files: &[(&str, &str)]) {
    for (file, text) in files {
        w.push_by_hand("web", "main", file, text);
    }
}

/// Checkout `web` on the list, its base holding `files` as last fetched.
async fn web_holding(w: &World, files: &[(&str, &str)]) {
    let web = w.checkout("web").await;
    base_holds(w, files);
    w.git(&web, &["fetch", "-q", "origin"]).unwrap();
}

const GATED_BY_SCRIPT: &str = "[gate]\nfast = \"./gate.sh\"\n";

/// `checkout show`'s fit named `fit`.
async fn shown(w: &World, fit: &str) -> Value {
    let show = w.app.checkout_show("web").await.unwrap();
    let found = show["fits"].as_array().unwrap().iter().find(|f| f["fit"] == fit).cloned();
    found.unwrap_or_else(|| panic!("no {fit} in {show}"))
}

#[tokio::test]
async fn a_truefit_config_its_gate_never_runs_is_a_finding_naming_the_checkout_the_fit_and_the_file() {
    let w = World::new();
    let gate = "#!/bin/sh\n# truefit contract is run elsewhere, they say\ncargo test\n";
    web_holding(&w, &[("truefit.toml", "[contract]\n"), ("gate.sh", gate), ("factorium.toml", GATED_BY_SCRIPT)]).await;
    let found = w.finding("unrun:web:truefit").await.expect("a finding for truefit");
    let (what, fix) = (found["what"].as_str().unwrap(), found["fix"].as_str().unwrap());
    assert!(what.contains("web") && what.contains("truefit.toml") && what.contains("`truefit check`"), "{what}");
    assert!(fix.contains("add `truefit check` to gate.sh") && fix.contains("[gate.left_out]"), "{fix}");
    assert!(!w.finding_keys().await.iter().any(|k| k.starts_with("unrun:web:") && k != "unrun:web:truefit"));
    assert_eq!(shown(&w, "truefit").await["state"], "unrun");
}

#[tokio::test]
async fn a_fit_whose_check_a_script_the_gate_runs_calls_is_no_finding() {
    let w = World::new();
    let gate = "#!/bin/sh\nset -eu\ncargo test\ntruefit check\n";
    let toml = "[gate]\nfast = \"cargo fmt --check\"\nslow = \"sh ./gate.sh\"\n";
    web_holding(&w, &[("truefit.toml", "[contract]\n"), ("gate.sh", gate), ("factorium.toml", toml)]).await;
    assert_eq!(w.finding("unrun:web:truefit").await, None);
    assert_eq!(
        shown(&w, "truefit").await,
        json!({ "fit": "truefit", "config": "truefit.toml", "call": "truefit check", "state": "run", "in": "gate.sh" })
    );
}

const WRAPPED: &str = "[gate]\nfast = \"./scripts/fast\"\n";

#[tokio::test]
async fn a_wrapper_runs_the_checks_in_the_gate_script_it_calls() {
    let w = World::new();
    web_holding(
        &w,
        &[
            ("factorium.toml", WRAPPED),
            ("scripts/fast", "#!/bin/sh\nset -eu\n./gate.sh\n"),
            ("gate.sh", "slimfit check\ntruefit contract\ndocfit check\n"),
            ("slimfit.toml", "[check]\n"),
            ("truefit.toml", "[contract]\n"),
            ("docfit.toml", "[budget]\n"),
        ],
    )
    .await;
    assert!(!w.finding_keys().await.iter().any(|k| k.starts_with("unrun:web:")));
    for (fit, state) in [("slimfit", "run"), ("truefit", "legacy"), ("docfit", "run")] {
        let f = shown(&w, fit).await;
        assert_eq!(f["state"], state, "{f}");
        assert_eq!(f["in"], "gate.sh", "{f}");
    }
}

#[tokio::test]
async fn a_wrapper_that_comments_out_the_gate_still_needs_the_check() {
    let w = World::new();
    let wrapper = "  # ./gate.sh\ntest -f truefit.toml # ./gate.sh\n";
    let config = "note = \"truefit check\"\n";
    web_holding(
        &w,
        &[
            ("factorium.toml", WRAPPED),
            ("scripts/fast", wrapper),
            ("gate.sh", "truefit check\n"),
            ("truefit.toml", config),
        ],
    )
    .await;
    assert!(w.finding("unrun:web:truefit").await.is_some());
    assert_eq!(shown(&w, "truefit").await["add_to"], "scripts/fast");
}

#[tokio::test]
async fn a_cycle_between_gate_scripts_still_finds_the_checks_in_each_file() {
    let w = World::new();
    let toml = "[gate]\nfast = \"cargo test\"\nslow = \"./a.sh\"\n";
    web_holding(
        &w,
        &[
            ("factorium.toml", toml),
            ("a.sh", "truefit contract\n./b.sh\n"),
            ("b.sh", "./a.sh\n./gate.sh\n"),
            ("gate.sh", "truefit check\n"),
            ("truefit.toml", ""),
        ],
    )
    .await;
    let f = shown(&w, "truefit").await;
    assert_eq!(f["state"], "run", "{f}");
    assert_eq!(f["in"], "gate.sh", "{f}");
    assert_eq!(f["also"], "a.sh", "{f}");
}

#[tokio::test]
async fn a_chain_of_wrappers_by_shell_dot_and_path_still_finds_the_check() {
    let w = World::new();
    let toml = "[gate]\nfast = \"CI=1 sh -eu scripts/fast\"\n";
    web_holding(
        &w,
        &[
            ("factorium.toml", toml),
            ("scripts/fast", "#!/bin/sh\n. ./scripts/lib.sh\nif true; then exec bash gate.sh; fi\n"),
            ("scripts/lib.sh", "x=1\n"),
            ("gate.sh", "cargo test && FLAG=1 ./checks/truefit\n"),
            ("checks/truefit", "#!/bin/sh\ntruefit check\n"),
            ("truefit.toml", "[contract]\n"),
        ],
    )
    .await;
    let f = shown(&w, "truefit").await;
    assert_eq!((f["state"].clone(), f["in"].clone()), (json!("run"), json!("checks/truefit")), "{f}");
}

#[tokio::test]
async fn an_assignment_an_argument_or_a_redirection_naming_a_file_is_never_read_as_a_script() {
    let w = World::new();
    let gate = "#!/bin/sh\nVAR=$x/y cargo test --manifest-path Cargo.toml > out/x.json\njq . data.json < in/a.json\n";
    let check = "slimfit check\n";
    web_holding(
        &w,
        &[
            ("factorium.toml", GATED_BY_SCRIPT),
            ("gate.sh", gate),
            ("VAR=$x/y", check),
            ("Cargo.toml", check),
            ("out/x.json", check),
            ("data.json", check),
            ("in/a.json", check),
            ("slimfit.toml", "[check]\n"),
        ],
    )
    .await;
    let f = shown(&w, "slimfit").await;
    assert_eq!((f["state"].clone(), f["add_to"].clone()), (json!("unrun"), json!("gate.sh")), "{f}");
}

#[tokio::test]
async fn a_program_path_holding_an_equals_sign_is_run_not_read_as_an_assignment() {
    let w = World::new();
    web_holding(
        &w,
        &[
            ("factorium.toml", GATED_BY_SCRIPT),
            ("gate.sh", "#!/bin/sh\n./checks/mode=fast\n"),
            ("checks/mode=fast", "#!/bin/sh\nslimfit check\n"),
            ("slimfit.toml", "[check]\n"),
        ],
    )
    .await;
    let f = shown(&w, "slimfit").await;
    assert_eq!((f["state"].clone(), f["in"].clone()), (json!("run"), json!("checks/mode=fast")), "{f}");
}

#[tokio::test]
async fn left_out_fits_show_their_own_reasons_without_findings() {
    let w = World::new();
    let toml = format!(
        r#"{GATED_BY_SCRIPT}
[gate.left_out]
slimfit = "the suite runs on the build host"
truefit = "no real system to tie to yet"
"#
    );
    web_holding(
        &w,
        &[
            ("slimfit.toml", "[check]\n"),
            ("truefit.toml", "[contract]\n"),
            ("gate.sh", "#!/bin/sh\ncargo test\ntruefit next --all\n"),
            ("factorium.toml", &toml),
        ],
    )
    .await;
    for (fit, why) in [("slimfit", "the suite runs on the build host"), ("truefit", "no real system to tie to yet")] {
        let f = shown(&w, fit).await;
        assert_eq!(f["state"], "left_out", "{fit} state: {f}");
        assert_eq!(f["why"], why, "{fit} reason: {f}");
    }
    assert_eq!(w.finding("unrun:web:slimfit").await, None, "slimfit is left out");
    assert_eq!(truefit_findings(&w).await, Vec::<Value>::new(), "truefit is left out");
}

#[tokio::test]
async fn left_out_naming_no_fit_is_refused_naming_the_fits() {
    let w = World::new();
    let toml = format!("{GATED_BY_SCRIPT}\n[gate.left_out]\ntrufit = \"typo\"\n");
    web_holding(&w, &[("factorium.toml", &toml)]).await;
    let refused = w.app.checkout_show("web").await.unwrap_err();
    assert_eq!(refused.code, "bad_declaration");
    assert!(refused.message.contains("`trufit`") && refused.message.contains("slimfit, truefit, docfit"), "{refused}");
}

#[tokio::test]
async fn checkout_add_warns_of_a_fit_its_gate_never_runs_as_doctor_finds_it() {
    let w = World::new();
    let path = w.repo("web");
    base_holds(&w, &[("docfit.toml", "[budget]\n"), ("factorium.toml", "[gate]\nfast = \"cargo test\"\n")]);
    let added = w.app.checkout_add("web", &path, "main", "proving", None).await.unwrap();
    let warnings = added["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{added}");
    assert_eq!(warnings[0], json!(w.finding("unrun:web:docfit").await.unwrap()));
    assert!(warnings[0]["fix"].as_str().unwrap().contains("to factorium.toml's [gate]"), "{added}");
}

/// doctor's findings for `web`'s truefit, by key.
async fn truefit_findings(w: &World) -> Vec<Value> {
    let keys = ["unrun:web:truefit", "legacy:web:truefit", "twice:web:truefit"];
    w.findings().await.into_iter().filter(|f| keys.contains(&f["key"].as_str().unwrap())).collect()
}

/// `web` on the list, its gate.sh `gate` and truefit.toml at its root.
async fn truefit_gated_by(w: &World, gate: &str) {
    web_holding(w, &[("truefit.toml", "[contract]\n"), ("gate.sh", gate), ("factorium.toml", GATED_BY_SCRIPT)]).await;
}

#[tokio::test]
async fn a_gate_on_the_old_truefit_contract_runs_its_narrower_check_which_doctor_names_quietly() {
    let w = World::new();
    truefit_gated_by(&w, "#!/bin/sh\nset -eu\nFACTORIUM_STANDIN_PREBUILT=1 truefit contract >/dev/null\n").await;
    assert_eq!(
        shown(&w, "truefit").await,
        json!({ "fit": "truefit", "config": "truefit.toml", "call": "truefit check", "state": "legacy", "in": "gate.sh", "runs": "truefit contract" })
    );
    let found = truefit_findings(&w).await;
    assert_eq!(found.len(), 1, "{found:?}");
    let (what, fix) = (found[0]["what"].as_str().unwrap(), found[0]["fix"].as_str().unwrap());
    assert_eq!((found[0]["key"].clone(), found[0]["quiet"].clone()), (json!("legacy:web:truefit"), json!(true)));
    assert!(what.contains("`truefit contract`") && what.contains("stand-ins"), "{what}");
    assert!(fix.contains("replace `truefit contract` with `truefit check` in gate.sh"), "{fix}");
}

#[tokio::test]
async fn a_gate_running_both_truefit_checks_runs_the_whole_one_and_is_told_to_drop_the_old() {
    let w = World::new();
    truefit_gated_by(&w, "#!/bin/sh\nset -eu\ntruefit contract\ntruefit check\n").await;
    assert_eq!(shown(&w, "truefit").await["state"], "run");
    let found = truefit_findings(&w).await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((found[0]["key"].clone(), found[0]["quiet"].clone()), (json!("twice:web:truefit"), json!(true)));
    let fix = found[0]["fix"].as_str().unwrap();
    assert!(fix.contains("drop `truefit contract` from gate.sh"), "{fix}");
}

#[tokio::test]
async fn a_comment_a_like_command_a_real_run_next_or_a_promise_alone_runs_no_truefit_check() {
    for line in [
        "# truefit check",
        "cargo test # then truefit check",
        "truefit checks",
        "truefit check-promises",
        "mytruefit check",
        "truefit contract --real orca",
        "truefit check --real",
        "truefit next --all",
        "truefit promise",
    ] {
        let w = World::new();
        truefit_gated_by(&w, &format!("#!/bin/sh\ncargo test\n{line}\n")).await;
        assert_eq!(shown(&w, "truefit").await["state"], "unrun", "{line}");
        assert_eq!(truefit_findings(&w).await.len(), 1, "{line}");
    }
}

/// The fits' calls `text` names among the checks to run before `done`.
fn told_before_done(text: &str) -> Vec<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (_, checks) = text.split_once("as the repo's gate lists them (").unwrap_or_else(|| panic!("no checks: {text}"));
    let (checks, _) = checks.split_once(')').unwrap();
    let named = checks.split('`').skip(1).step_by(2);
    named.filter(|c| FITS.iter().any(|f| c.split(' ').next() == Some(f.name))).map(str::to_owned).collect()
}

/// Told truefit's older check, workers handed in promises they had not
/// marked, and each landing went red on them. slimfit's check runs every
/// test: it is the landing's.
#[tokio::test]
async fn a_worker_is_told_to_run_the_fits_own_checks_before_it_hands_in() {
    let w = World::new();
    w.working(CLAUDE, "t").await;
    let own: Vec<&str> = FITS.iter().filter(|f| f.name != "slimfit").map(|f| f.call).collect();
    let rules = w.data().root().join("role/worker").join(RULES);
    for file in [rules, w.data().brief("web-1-1")] {
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(told_before_done(&text), own, "{}", file.display());
    }
}
