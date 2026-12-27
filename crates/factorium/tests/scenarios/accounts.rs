//! Accounts are stablehand's (factorium#288): a worker starts on the
//! account `stablehand pick` takes, told the sessions factorium runs on
//! each; its session is handed its login by `stablehand credential`, a token by a
//! file, a bound login's files linked into a home kept for the account;
//! a limit its screen shows is told to `stablehand limit`; and
//! `factorium accounts` answers `stablehand status`.

use factorium_harness::Harness;
use factorium_host::fork::Alone as _;
use serde_json::json;

use crate::fixture::{CLAUDE, World, installing, quoted_word, refused, unlinked, worker, write_session};
use factorium::host::Host;
use factorium_domain::issue::On;

/// This machine's name, as a bound login's machine names it.
pub(crate) fn this_machine() -> String {
    let out = std::process::Command::new("hostname").arg("-s").output_alone().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// A codex account `name` bound to this machine, its home where stablehand
/// keeps it, wherever that is: that home.
fn bound(w: &World, name: &str) -> std::path::PathBuf {
    let home = w.host.home().join("logins").join(name);
    std::fs::create_dir_all(&home).unwrap();
    w.host.programs.stablehand.lock().unwrap().bound(name, "codex", &this_machine(), &home);
    home
}

/// The `stablehand` commands run, oldest first.
fn asked(w: &World) -> Vec<String> {
    let ran = w.host.ran.lock().unwrap();
    ran.iter().filter_map(|r| r.strip_prefix("stablehand ")).map(str::to_string).collect()
}

#[tokio::test]
async fn a_worker_starts_on_stablehand_s_pick_its_secret_off_the_command_line_and_its_file_gone_once_read() {
    // A data directory a shell would split, or end a quote in: the secrets
    // file's path is one word of the line all the same.
    let w = World::on("it's a dir $HOME/factorium.db");
    // A secret a shell would split, expand or end a quote in: one value all the same.
    let secret = "sk-ant-it's $HOME `x` \"very\" secret";
    w.host.programs.stablehand.lock().unwrap().portable("team", "claude-code", secret);
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
    let secrets = w.data().secrets();
    w.begun().await;
    let kept = std::fs::read_dir(&secrets).unwrap().count();
    *w.host.programs.backend.refuse_open.lock().unwrap() = true;
    let refused = w.app.tick().await.unwrap_err();
    assert!(refused.message.contains("terminal open: terminal open refused"), "not the kit's: {refused:?}");
    assert_eq!(std::fs::read_dir(&secrets).unwrap().count(), kept, "a terminal that never opened leaves no secret");
    *w.host.programs.backend.refuse_open.lock().unwrap() = false;
    // The discard of the refused start's worktree, beside the ticks, may claim the issue first.
    crate::fixture::bounded("the discard", w.app.beside_ended()).await;
    w.tick().await;
    let wk = worker(&w.app).await;
    assert_eq!(wk["account"], "team");
    let pick = format!("pick --machine {}", this_machine());
    assert!(asked(&w).contains(&pick), "on this machine, none running yet: {:?}", asked(&w));
    assert!(asked(&w).contains(&"credential team --json".to_string()), "{:?}", asked(&w));
    let line = w.terminal(wk["terminal"].as_str().unwrap()).line;
    assert!(!line.contains("sk-ant-"), "{line}");
    let bin = std::env::current_exe().unwrap().parent().unwrap().to_string_lossy().into_owned();
    assert!(
        line.contains(&format!("PATH='{bin}:")) || line.contains(&format!("PATH={bin}:")),
        "factorium by name: {line}"
    );
    // The kit's `claude` is named by name: no directory of its own, so no
    // empty entry, which would search the session's working directory.
    assert!(!line.contains(&format!("{bin}::")), "{line}");
    // What the shell does with the line's start: read the secret, remove the file.
    let parts: Vec<&str> = line.splitn(3, " && ").collect();
    let file = quoted_word(parts[0], 2);
    assert!(file.starts_with(&secrets.to_string_lossy().into_owned()), "{file}");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let shell = format!("{} && {} && printenv CLAUDE_CODE_OAUTH_TOKEN", parts[0], parts[1]);
    let out = std::process::Command::new("sh").args(["-c", &shell]).output_alone().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end_matches('\n'), secret);
    assert!(!std::path::Path::new(&file).exists());

    // The watch starts on its account's secret too, read from a file under secrets().
    w.app.worker_escalate(crate::fixture::id(&wk), "which API version?").await.unwrap();
    w.advance(5);
    w.tick().await;
    let watch = {
        let t = w.host.programs.backend.terminals.lock().unwrap();
        t.values().find(|t| t.title == "factorium watch").cloned().expect("the watch's terminal")
    };
    let wparts: Vec<&str> = watch.line.splitn(3, " && ").collect();
    let wfile = quoted_word(wparts[0], 2);
    let reads = watch.line.starts_with(". ") && wfile.starts_with(&secrets.to_string_lossy().into_owned());
    assert!(reads && !watch.line.contains("sk-ant"), "it reads its secret from a file first: {}", watch.line);

    // It counts on its account from then on, beside the worker.
    w.advance(5);
    w.tick().await;
    let both = format!("pick --machine {} --running team=2", this_machine());
    assert!(asked(&w).contains(&both), "{:?}", asked(&w));
}

#[tokio::test]
async fn stablehand_is_told_the_sessions_factorium_runs_on_each_account_and_a_full_one_takes_no_more() {
    let w = World::new();
    {
        let mut books = w.host.programs.stablehand.lock().unwrap();
        books.portable("team", "claude-code", "sk-1");
        books.accounts.get_mut("team").unwrap().sessions = Some(1);
    }
    w.checkout("web").await;
    w.kit().await;
    w.app.issue_add("web", "one", "body", false, &[]).await.unwrap();
    w.app.issue_add("web", "two", "body", false, &[]).await.unwrap();
    assert!(w.tick().await.started.is_some());
    assert_eq!(worker(&w.app).await["account"], "team");
    let t = w.tick().await;
    assert!(t.started.is_none(), "{t:?}");
    let pick = format!("pick --machine {} --running team=1", this_machine());
    assert!(asked(&w).contains(&pick), "{:?}", asked(&w));
    assert!(t.held.as_deref().unwrap().contains("stablehand picks none (team: full)"), "{t:?}");
    let envs = asked(&w).iter().filter(|a| a.starts_with("credential ")).count();
    assert_eq!(envs, 1, "the secret is read for the one start, not for each look at a waiting issue");
}

#[tokio::test]
async fn a_bound_login_s_sessions_start_in_a_home_of_their_own_its_login_linked_and_their_turns_are_read_there() {
    let w = World::new();
    let account = bound(&w, "night");
    // The host user's own codex login: not the session's.
    let own = w.host.home().join(".codex/auth.json");
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::write(&own, "{}").unwrap();
    let wk = w.working("codex=codex", "t").await;
    assert_eq!(wk["account"], "night");
    let line = w.terminal(wk["terminal"].as_str().unwrap()).line;
    // Its home is the one this host keeps for the account, not the
    // account's: only its login file is linked in from there.
    let home = w.data().kept_on("codex", "night");
    assert_eq!(line.matches("CODEX_HOME=").count(), 1, "{line}");
    let at = home.display();
    assert!(line.contains(&format!("CODEX_HOME='{at}'")) || line.contains(&format!("CODEX_HOME={at} ")), "{line}");
    assert_eq!(std::fs::read_link(home.join("auth.json")).unwrap(), account.join("auth.json"));
    assert!(!line.starts_with(". "), "a bound login has no secret to read: {line}");
    let brief = w.data().brief("web-1-1");
    assert_eq!(w.recorded_home(Harness::Codex, &brief.to_string_lossy()), home, "its start recorded its home");

    // Stablehand failing since start does not move where its turn is read, nor ask stablehand.
    w.host.programs.stablehand.lock().unwrap().fault = Some("its books are of a schema it cannot read".into());
    let cwd = wk["worktree"].as_str().unwrap();
    let now = (w.app_now() / 1000) as u64;
    write_session(&w, Harness::Codex, cwd, true, now);
    let asked_before = asked(&w).len();
    w.advance(45);
    w.tick().await;
    assert_eq!(worker(&w.app).await["status"], "working", "its open turn, in the login's home, is read");
    let shown: Vec<String> =
        asked(&w)[asked_before..].iter().filter(|a| a.starts_with("account show")).cloned().collect();
    assert!(shown.is_empty(), "no reader of its session asks stablehand: {shown:?}");
    w.host.programs.stablehand.lock().unwrap().fault = None;

    // The watch on the same account: its turn is read there too.
    w.app.worker_escalate(crate::fixture::id(&wk), "which API version?").await.unwrap();
    w.advance(5);
    assert_eq!(w.tick().await.watch.unwrap()["round"], json!(null), "its session is not up yet");
    let watch = w.data().watch();
    let at = (w.app_now() / 1000) as u64;
    write_session(&w, Harness::Codex, &watch.to_string_lossy(), false, at);
    w.advance(5);
    assert_eq!(w.tick().await.watch.unwrap()["round"]["n"], 1, "its idle turn, in the login's home, is read");
}

#[tokio::test]
async fn a_used_up_account_is_told_to_stablehand_and_no_worker_starts_on_it_until_it_lifts() {
    let w = World::new();
    bound(&w, "night");
    let wk = w.working("codex=codex", "t").await;
    assert_eq!(wk["account"], "night");
    crate::fixture::bounded("the daemon's first readings", w.app.beside_ended()).await;
    w.set_screen(
        wk["terminal"].as_str().unwrap(),
        &["■ You've hit your usage limit reached.", "Increase your limits to continue using Codex."],
    );
    let t = w.tick().await;
    assert_eq!(t.seen[0]["ended"], "quota");
    assert!(crate::fixture::closed(&w.app, wk["terminal"].as_str().unwrap()).await, "its terminal is closed");
    assert!(asked(&w).contains(&"limit night".to_string()), "no reset on its screen: {:?}", asked(&w));
    assert!(
        t.started.is_none()
            && t.held.as_deref().unwrap().contains("(a session met the account's limit: it lifts at its next reading)"),
        "{t:?}"
    );
    // No rest of factorium's own: the limit holds until stablehand lifts it, at its next
    // reading, which the daemon has made within the hour.
    w.advance(30);
    assert!(w.tick().await.started.is_none(), "still at its limit");
    assert_eq!(w.app.accounts().await.unwrap()[0]["pace"], "used_up");
    w.host.programs.stablehand.lock().unwrap().read("night");
    assert!(w.tick().await.started.is_some(), "read again, it takes a session");
    let issue = w.app.issue_show("web", 1).await.unwrap();
    assert_ne!(issue["worker"], wk["worker"], "its issue starts again, on a new worker");

    // truefit's stablehand fault `limit-refused`: stablehand refuses to book the limit, so the
    // worker still ends, saying stablehand's words, and its issue starts again on it.
    let wk2 = worker(&w.app).await;
    w.host.programs.fault("limit-refused", true);
    w.set_screen(
        wk2["terminal"].as_str().unwrap(),
        &["■ You've hit your usage limit reached.", "Increase your limits to continue using Codex."],
    );
    let t = w.tick().await;
    let mut started = t.started.clone();
    if started.is_none() {
        // The discard of attempt 1's worktree, beside the ticks, may claim the issue first.
        crate::fixture::bounded("the discard", w.app.beside_ended()).await;
        started = w.tick().await.started;
    }
    assert_eq!(t.seen[0]["ended"], "quota");
    let unbooked = t.seen[0]["unbooked"].as_str().unwrap();
    assert!(unbooked.contains("stablehand limit night") && unbooked.contains("Permission denied"), "{t:?}");
    assert!(unbooked.ends_with("(fault)"), "{t:?}");
    assert!(crate::fixture::closed(&w.app, wk2["terminal"].as_str().unwrap()).await, "its terminal is closed");
    assert!(w.host.programs.stablehand.lock().unwrap().limits.is_empty(), "no limit booked");
    assert!(started.is_some(), "the account is picked again: {t:?}");
    let wk3 = worker(&w.app).await;
    assert_eq!(wk3["account"], "night");
    assert_ne!(wk3["worker"], wk2["worker"], "its issue starts again, on a new worker");

    // A limit stablehand cannot take (account removed) is said and the worker still ends.
    w.host.programs.fault("limit-refused", false);
    w.host.programs.stablehand.lock().unwrap().accounts.remove("night");
    w.set_screen(
        wk3["terminal"].as_str().unwrap(),
        &["■ You've hit your usage limit reached.", "Increase your limits to continue using Codex."],
    );
    let t = w.tick().await;
    assert_eq!(t.seen[0]["ended"], "quota");
    assert!(t.seen[0]["unbooked"].as_str().unwrap().contains("no_account"), "{t:?}");
}

/// agy's individual quota and its 1.5.17 third-party quota (Claude-and-GPT group), as a
/// horizon-labs worker's screen showed it on 2026-11-26, wrapped at the width: each is told
/// to stablehand with its reset time (and `3p-5h` window for third-party), and its worker
/// is parked, not found hung half an hour on.
#[tokio::test]
async fn agy_s_third_party_quota_books_its_account_s_claude_and_gpt_window_and_is_not_hung() {
    let w = World::new();
    let home = w.host.home().join("logins/sky");
    std::fs::create_dir_all(&home).unwrap();
    w.host.programs.stablehand.lock().unwrap().bound("sky", "agy", &this_machine(), &home);
    let wk = w.working("agy=agy", "t").await;
    assert_eq!(wk["account"], "sky");
    let term = wk["terminal"].as_str().unwrap();
    w.set_screen(
        term,
        &["⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 2h.", ""],
    );
    let until = w.app_now() + 2 * 3_600_000;
    let t = w.tick().await;
    assert_eq!(t.seen[0]["limited"], until, "{t:?}");
    let at = factorium_domain::when::utc(until + 999);
    assert!(asked(&w).contains(&format!("limit sky --resets-at {at}")), "{:?}", asked(&w));
    assert_eq!(w.host.programs.stablehand.lock().unwrap().limits["sky"], Some(until / 1000 * 1000));

    // Past the reset, the worker resumes, then hits third-party quota.
    w.set_screen(term, &[">"]);
    w.advance(121);
    w.tick().await;
    w.set_screen(
        term,
        &[
            "⚠ Third-party quota reached. Please switch to Gemini models or upgrade your subscription to increase",
            "your limits.",
            "Resets in 2h17m29s.",
            "Error ID: 1ccc8031-f3ad-4089-b571-ae8837833b67-61",
            "────────────────────────────────────────",
            ">",
        ],
    );
    let until = w.app_now() + (2 * 3600 + 17 * 60 + 29) * 1000;
    let t = w.tick().await;
    assert_eq!(t.seen[0]["limited"], until, "{t:?}");
    let at = factorium_domain::when::utc(until + 999);
    assert!(asked(&w).contains(&format!("limit sky --resets-at {at} --window 3p-5h")), "{:?}", asked(&w));
    w.advance(31);
    w.tick().await;
    let key = format!("worker:{}", wk["worker"].as_str().unwrap());
    let d = w.app.doctor().await.unwrap();
    assert!(!crate::fixture::finding_keys(&d).contains(&key), "not hung: {d}");
    assert_eq!(d["limited"][0]["worker"], wk["worker"], "{d}");
}

#[tokio::test]
async fn an_account_stablehand_does_not_keep_or_no_session_may_start_on_here_is_refused_at_add() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    {
        let mut books = w.host.programs.stablehand.lock().unwrap();
        books.bound("away", "codex", "some-other-mac", std::path::Path::new("/nowhere"));
        books.portable("out", "claude-code", "sk-1");
        books.accounts.get_mut("out").unwrap().logged_in = false;
        books.portable("ok", "claude-code", "sk-2");
    }
    let on = |account: &str| On { role: None, account: Some(account.into()), model: None };
    let why = |r: factorium::Answer| r.unwrap_err().message;
    let add = |a: &'static str| w.app.issue_add_on("web", "t", "body", None, &[], on(a));
    refused(add("ghost").await, "no_account");
    assert!(why(add("ghost").await).contains("no account `ghost`"));
    assert!(why(add("away").await).contains("its login is bound to `some-other-mac`"));
    assert!(why(add("out").await).contains("it is not logged in: `stablehand account login out`"));
    assert_eq!(add("ok").await.unwrap()["account"], "ok");
}

#[tokio::test]
async fn without_stablehand_a_worker_starts_on_claude_code_alone_on_the_host_s_own_login_and_doctor_says_why() {
    // Not found, and found but answering a fault: the same fallback.
    for broken in ["missing", "fault"] {
        let w = World::new();
        w.host.programs.stablehand.lock().unwrap().portable("team", "claude-code", "sk-1");
        w.checkout("web").await;
        // codex first: without stablehand no account of it, nor its windows, is known.
        w.kit_of(&["codex=codex", CLAUDE]).await;
        // The command stablehand keeps, which it cannot be asked for: not the fallback's.
        w.stablehand_commands(&["claude-code=claude --kept"]);
        match broken {
            "missing" => w.host.missing.lock().unwrap().push("stablehand".into()),
            _ => {
                w.host.programs.stablehand.lock().unwrap().fault =
                    Some("its books are of a schema it cannot read".into())
            }
        }
        w.app.issue_add("web", "t", "body", false, &[]).await.unwrap();
        let found = w.finding("stablehand").await.unwrap_or_else(|| panic!("{broken}: a finding"));
        let (what, fix) = (found["what"].as_str().unwrap(), found["fix"].as_str().unwrap());
        assert!(what.contains("stablehand cannot say which account"), "{broken}: {what}");
        match broken {
            "missing" => assert!(fix.contains("brew install sunfmin/tap/stablehand"), "{fix}"),
            _ => assert!(fix.contains("its books are of a schema it cannot read"), "the fault's own words: {fix}"),
        }
        let t = w.tick().await;
        assert!(t.started.is_some(), "{broken}: {t:?}");
        let wk = worker(&w.app).await;
        assert_eq!((wk["harness"].clone(), wk["account"].clone()), (json!("claude-code"), json!(null)), "{broken}");
        let line = w.terminal(wk["terminal"].as_str().unwrap()).line;
        assert!(!line.starts_with(". "), "{broken}: no account's secret: {line}");
        assert!(line.contains("claude --dangerously-skip-permissions"), "{broken}: the built-in command: {line}");
        assert!(!line.contains("--kept"), "{broken}: {line}");

        // stablehand answers again: starts go through it, and the finding is gone.
        w.host.missing.lock().unwrap().clear();
        w.host.programs.stablehand.lock().unwrap().fault = None;
        assert!(w.finding("stablehand").await.is_none(), "{broken}");
        w.app.issue_add("web", "u", "body", false, &[]).await.unwrap();
        assert!(w.tick().await.started.is_some());
        // stablehand's order again: codex first.
        assert_eq!(w.worker_on("web", 2).await["harness"], "codex", "{broken}");
        assert!(w.host.ran.lock().unwrap().iter().any(|r| r.starts_with("stablehand pick --machine")));
    }
}

#[tokio::test]
async fn factorium_accounts_answers_stablehand_s_status() {
    let w = World::new();
    w.host.programs.stablehand.lock().unwrap().portable("team", "claude-code", "sk-ant-very-secret");
    bound(&w, "night");
    let accounts = w.app.accounts().await.unwrap();
    let names: Vec<_> = accounts.as_array().unwrap().iter().map(|a| a["name"].clone()).collect();
    assert_eq!(names, [json!("night"), json!("team")]);
    assert!(!accounts.to_string().contains("sk-ant"), "{accounts}");
    assert_eq!(asked(&w), ["status"]);
}

#[tokio::test]
async fn an_account_s_login_file_takes_the_place_of_the_host_user_s_link_that_would_hold_it() {
    let w = World::new();
    // kimi links the host user's whole `credentials` directory; an
    // account's login is one file in it.
    let own = w.host.home().join(".kimi-code/credentials");
    std::fs::create_dir_all(&own).unwrap();
    let account = w.host.home().join("logins/moon");
    std::fs::create_dir_all(&account).unwrap();
    w.host.programs.stablehand.lock().unwrap().bound("moon", "kimi", &this_machine(), &account);
    let wk = w.working("kimi=kimi", "t").await;
    assert_eq!(wk["account"], "moon");
    let home = w.data().kept_on("kimi", "moon");
    let credentials = home.join("credentials");
    assert!(!credentials.is_symlink(), "not the host user's: {}", credentials.display());
    let linked = std::fs::read_link(credentials.join("kimi-code.json")).unwrap();
    assert_eq!(linked, account.join("credentials/kimi-code.json"));
    assert!(std::fs::read_dir(&own).unwrap().next().is_none(), "nothing is written into the host user's");
}

/// A Claude Code account bound to this machine, its home the host user's
/// `~/.claude`, as claude-code-2 was on 2026-11-29. Its session runs in
/// `~/.claude`, which its line leaves it. Escalated with no session file
/// there, it is doctor's finding, not a run of missed deliveries; once its
/// file is there, none. Then it writes each prompt it takes there and the backend
/// sees none of its turns start: the watch's restart is read where the
/// session wrote it, submitted, and its worker resumed.
#[tokio::test]
async fn a_bound_claude_code_worker_is_read_where_its_session_runs_and_a_restart_the_backend_did_not_see_resumes_it() {
    let w = World::new();
    let home = w.host.home().join(".claude");
    w.host.programs.stablehand.lock().unwrap().bound("claude-code-2", "claude-code", &this_machine(), &home);
    let wk = w.working(CLAUDE, "t").await;
    assert_eq!(wk["account"], "claude-code-2");
    w.app.worker_escalate(crate::fixture::id(&wk), "stuck").await.unwrap();
    let key = format!("unrecorded:{}", wk["worker"].as_str().unwrap());
    let doctor = w.app.doctor().await.unwrap();
    let found = crate::fixture::findings(&doctor).iter().find(|f| f["key"] == key.as_str()).cloned();
    let found = found.unwrap_or_else(|| panic!("{key}: {doctor}"));
    assert!(found["what"].as_str().unwrap().contains(&home.display().to_string()), "{found}");
    w.claude_session(wk["worktree"].as_str().unwrap(), false, (w.app_now() / 1000) as u64);
    let doctor = w.app.doctor().await.unwrap();
    assert!(crate::fixture::findings(&doctor).iter().all(|f| f["key"] != key.as_str()), "{doctor}");

    w.takes_unseen(wk["terminal"].as_str().unwrap());
    let said = w.app.watch_restart(crate::fixture::id(&wk), "use v2.", false).await.unwrap();
    assert_eq!((&said["delivery"], &said["resumed"]), (&json!("submitted"), &json!(true)), "{said}");
    assert_eq!(worker(&w.app).await["status"], "working");
}

/// Claude Code's usage-limit dialog, as eight workers sat at it on
/// 2026-12-06 reported `working`: its account is told to stablehand as used
/// up until the time the dialog names on the host's clock (`+09:00` here),
/// nothing is typed at the dialog, the worker ends, and its issue starts
/// again on the account stablehand picks next.
#[tokio::test]
async fn claude_code_s_usage_limit_dialog_books_its_account_until_its_reset_and_its_issue_moves_on() {
    let w = World::tokyo();
    for name in ["a-nate", "b-jp"] {
        w.host.programs.stablehand.lock().unwrap().portable(name, "claude-code", &format!("sk-{name}"));
    }
    let wk = w.working(CLAUDE, "t").await;
    assert_eq!(wk["account"], "a-nate");
    let terminal = wk["terminal"].as_str().unwrap();
    w.set_screen(
        terminal,
        &[
            "  What do you want to do?",
            "  ❯ 1. Stop and wait for limit to reset",
            "    2. Wait here, then continue automatically at Jan 16 at 6am",
            "    3. Switch to usage credits",
            "  Enter to confirm · Esc to cancel",
        ],
    );
    let sent = w.terminal(terminal).sent;
    let t = w.tick().await;
    assert_eq!(t.seen[0]["ended"], "quota", "{t:?}");
    assert_eq!(w.terminal(terminal).sent, sent, "no option of the dialog is chosen");
    assert!(crate::fixture::closed(&w.app, terminal).await, "its terminal is closed");
    // The world's clock reads 2027-01-15T17:00+09:00: the reset is the next morning's.
    assert!(asked(&w).contains(&"limit a-nate --resets-at 2027-01-15T21:00:00Z".to_string()), "{:?}", asked(&w));
    assert_eq!(w.host.programs.stablehand.lock().unwrap().limits["a-nate"], Some(1_800_046_800_000));
    assert!(t.started.is_some(), "{t:?}");
    let next = worker(&w.app).await;
    assert_eq!(next["account"], "b-jp", "the limited account takes no session: {next}");
    assert_ne!(next["worker"], wk["worker"], "its issue starts again, on a new worker");
}

/// stablehand missing as Homebrew installs it starts no watch round; missing for good, it does.
#[tokio::test]
async fn stablehand_missing_as_brew_installs_it_is_a_quiet_finding() {
    let w = World::new();
    w.kit().await;
    unlinked(&w.dir, "stablehand");
    w.host.missing.lock().unwrap().push("stablehand".into());
    let lock = installing(&w.dir, "stablehand");
    assert_eq!(w.finding("stablehand").await.expect("still shown")["quiet"], true);
    drop(lock);
    assert_ne!(w.finding("stablehand").await.expect("a finding")["quiet"], true);
}
