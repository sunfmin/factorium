//! The owner chat (docs/adr/0042): the owner's Feishu messages that quote no card, while
//! `owner_chat_dir` is set, taken at once with a reaction and answered by a stand-in Claude
//! Code taking one turn in that directory, beside the ticks; a chat's turns resume one
//! session until he says `/new`, messages sent while a turn runs are its next turn's, a turn
//! past `owner_chat_bound` is ended, and one that fails is told him and is a finding.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use factorium_harness::{Asked, Harness};
use serde_json::{Value, json};

use crate::fixture::{OWNER, World, program};

const MESSAGES: &str = "im.message.receive_v1";

/// A stand-in Claude Code: each run `n` keeps what it was asked (`asked<n>`), its arguments
/// (`args<n>`) and where it ran (`cwd<n>`), holds as `hold<n>` says if there is one, runs `then<n>`
/// (shell) if there is one, then prints `said<n>`, else `said`.
struct Claude {
    program: PathBuf,
    dir: PathBuf,
}

impl Claude {
    fn new(w: &World) -> Claude {
        let dir = w.dir.join("claude");
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.display();
        let script = format!(
            "#!/bin/sh\nd='{d}'\nn=$(( $(cat \"$d/n\" 2>/dev/null || echo 0) + 1 )); echo $n > \"$d/n\"\ncat > \"$d/asked$n\"\nprintf '%s\\n' \"$@\" > \"$d/args$n\"\npwd -P > \"$d/cwd$n\"\n[ -e \"$d/hold$n\" ] && sh \"$d/hold$n\"\n[ -e \"$d/then$n\" ] && . \"$d/then$n\"\ncat \"$d/said$n\" 2>/dev/null || cat \"$d/said\"\n"
        );
        let at = dir.join("claude");
        program(&at, &script);
        Claude { program: at, dir }
    }

    /// Run `n` answers `text` in session `session`; with no `n`, every run not told otherwise.
    fn answers(&self, n: Option<u32>, session: &str, text: &str) {
        let asked = Asked {
            session: session.into(),
            model: "claude-opus-5-5".into(),
            text: text.into(),
            tokens_in: 1000,
            tokens_out: 50,
        };
        let file = n.map_or("said".to_string(), |n| format!("said{n}"));
        std::fs::write(self.dir.join(file), Harness::ClaudeCode.chatted_stand_in(&asked)).unwrap();
    }

    /// Run `n` runs `shell` before it answers.
    fn then(&self, n: u32, shell: &str) {
        std::fs::write(self.dir.join(format!("then{n}")), shell).unwrap();
    }

    /// Run `n` holds until [`Claude::release`], as [`World::holds`] holds.
    fn hold(&self, w: &World, n: u32) {
        std::fs::write(self.dir.join(format!("hold{n}")), w.holds(&self.dir.join(format!("held{n}")))).unwrap();
    }

    fn release(&self, n: u32) {
        std::fs::write(self.dir.join(format!("held{n}/release")), "").unwrap();
    }

    /// What run `n` was asked, its arguments, and where it ran; empty if it did not run.
    fn run(&self, n: u32) -> (String, Vec<String>, String) {
        let read = |f: &str| std::fs::read_to_string(self.dir.join(format!("{f}{n}"))).unwrap_or_default();
        (read("asked"), read("args").lines().map(String::from).collect(), read("cwd").trim().to_string())
    }
}

/// A world whose owner is set, whose kit's Claude Code is the stand-in, and whose owner chat
/// runs in a directory of its own; the listeners ready. Answers it, the stand-in and the dir.
async fn chatting() -> (World, Claude, PathBuf) {
    let w = World::new();
    let claude = Claude::new(&w);
    claude.answers(None, "s-1", "好的，我看了。");
    w.kit_of(&[format!("claude-code={}", claude.program.display())]).await;
    let dir = w.dir.join("control");
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    w.app.settings_set_given(Some("feishu_owner"), Some(OWNER)).await.unwrap();
    w.app.settings_set_given(Some("owner_chat_dir"), Some(&dir.to_string_lossy())).await.unwrap();
    w.tick().await;
    let t = w.tick().await;
    assert!(t.heard.iter().any(|h| h["ready"] == true), "{:?}", t.heard);
    (w, claude, dir)
}

/// The owner's message `id`, quoting nothing, fed to the listener.
fn say(w: &World, id: &str, text: &str, at: i64) {
    let m = json!({
        "type": MESSAGES, "message_id": id, "sender_id": OWNER, "sender_type": "user",
        "chat_id": "oc_owner", "chat_type": "p2p", "message_type": "text", "content": text,
        "create_time": at.to_string(),
    });
    assert!(w.host.lark.lock().unwrap().listeners.lock().unwrap().feed(MESSAGES, &m.to_string()));
}

fn replies(w: &World) -> Vec<(String, String)> {
    w.host.lark.lock().unwrap().replies.clone()
}

fn reactions(w: &World) -> Vec<(String, String)> {
    w.host.lark.lock().unwrap().reactions.clone()
}

/// Ticks until the bot sent `n` replies, within a bound of real time (the turns run beside
/// the ticks): what the ticks heard meanwhile.
async fn replied(w: &World, n: usize) -> Vec<Value> {
    let at = Instant::now();
    let mut heard = Vec::new();
    while replies(w).len() < n {
        assert!(at.elapsed() < Duration::from_secs(20), "{} replies of {n}: {:?}", replies(w).len(), replies(w));
        heard.extend(w.tick().await.heard);
        std::thread::sleep(Duration::from_millis(30));
    }
    heard
}

fn has(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

/// The value after `flag` in `args`.
fn after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn same(a: &str, dir: &Path) -> bool {
    Path::new(a) == dir
}

#[tokio::test]
async fn an_unquoted_message_is_taken_at_once_and_answered_by_a_session_in_the_owner_chat_dir() {
    let (w, claude, dir) = chatting().await;
    say(&w, "om_m1", "我随便给你发个消息哦，你看看", 1_000);
    let t = w.tick().await;
    assert!(t.heard.iter().any(|h| h["message"] == "om_m1" && h["kept"] == true), "{:?}", t.heard);
    assert_eq!(reactions(&w), vec![("om_m1".to_string(), "OnIt".to_string())]);
    replied(&w, 1).await;

    // One turn of the session, in the directory, its prompt the message; as the owner's own
    // sessions there run: every setting source, no permission prompts.
    let (asked, args, cwd) = claude.run(1);
    assert_eq!(asked, "我随便给你发个消息哦，你看看");
    assert!(same(&cwd, &dir), "{cwd}");
    assert!(has(&args, "-p") && after(&args, "--output-format") == Some("stream-json"), "{args:?}");
    assert!(has(&args, "--dangerously-skip-permissions"), "{args:?}");
    assert!(!has(&args, "--setting-sources") && !has(&args, "--tools") && !has(&args, "--resume"), "{args:?}");
    assert_eq!(replies(&w), vec![("om_m1".to_string(), "好的，我看了。".to_string())]);

    // What the turn took is doctor's to read, the last day's sum; nothing fails.
    let d = w.doctor().await;
    assert_eq!(
        d["owner_chat"]["last_day"],
        json!({ "turns": 1, "ms": d["owner_chat"]["last_day"]["ms"], "tokens_in": 1000, "tokens_out": 50 })
    );
    assert_eq!(d["owner_chat"]["chats"]["oc_owner"]["session"], "s-1");
    assert!(w.finding("owner_chat").await.is_none());
}

#[tokio::test]
async fn the_same_chat_resumes_its_session_until_the_owner_says_new() {
    let (w, claude, _) = chatting().await;
    say(&w, "om_m1", "first", 1_000);
    replied(&w, 1).await;
    say(&w, "om_m2", "second", 2_000);
    replied(&w, 2).await;
    let (asked, args, _) = claude.run(2);
    assert_eq!((asked.as_str(), after(&args, "--resume")), ("second", Some("s-1")), "{args:?}");

    // 「/new」 is answered that a fresh one starts; the next message's turn names none.
    claude.answers(Some(3), "s-2", "新的会话。");
    say(&w, "om_m3", "/new", 3_000);
    replied(&w, 3).await;
    assert_eq!(replies(&w)[2], ("om_m3".to_string(), "好，开始新会话。".to_string()));
    assert_eq!(claude.run(3).0, "", "no turn for /new alone");
    say(&w, "om_m4", "third", 4_000);
    replied(&w, 4).await;
    let (asked, args, _) = claude.run(3);
    assert_eq!(asked, "third");
    assert!(!has(&args, "--resume"), "{args:?}");
    assert_eq!(replies(&w)[3], ("om_m4".to_string(), "新的会话。".to_string()));
    say(&w, "om_m5", "fourth", 5_000);
    replied(&w, 5).await;
    assert_eq!(after(&claude.run(4).1, "--resume"), Some("s-2"));
}

#[tokio::test]
async fn messages_sent_while_a_turn_runs_are_given_together_to_the_next_turn() {
    let (w, claude, _) = chatting().await;
    claude.hold(&w, 1);
    say(&w, "om_m1", "first", 1_000);
    w.tick().await;
    say(&w, "om_m2", "second", 61_000);
    say(&w, "om_m3", "third", 121_000);
    w.tick().await;
    // Each taken at once, none given to a turn while one runs.
    assert_eq!(reactions(&w).len(), 3);
    assert_eq!(claude.run(2).0, "");
    claude.release(1);
    replied(&w, 2).await;

    let (asked, _, _) = claude.run(2);
    let (second, third) = (asked.find("second").unwrap(), asked.find("third").unwrap());
    assert!(second < third, "in order: {asked}");
    assert!(
        asked.contains("09:01 +09:00] second") && asked.contains("09:02 +09:00] third"),
        "each with its time: {asked}"
    );
    assert_eq!(claude.run(3).0, "", "one turn for both");
    // The second turn's answer goes to the last message it was given.
    assert_eq!(replies(&w).iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["om_m1", "om_m3"]);
}

#[tokio::test]
async fn a_turn_past_its_bound_is_ended_and_one_that_fails_is_told_and_is_a_finding() {
    let (w, claude, _) = chatting().await;
    w.app.settings_set(Some("owner_chat_bound"), Some(1)).await.unwrap();
    let partial = json!({ "type": "assistant", "parent_tool_use_id": null, "message": { "content": [{ "type": "text", "text": "我先看看 doctor" }] } });
    // A subagent's message is its tool's, not the session's own.
    let nested = json!({ "type": "assistant", "parent_tool_use_id": "toolu_1", "message": { "content": [{ "type": "text", "text": "子任务在跑" }] } });
    claude.then(1, &format!("printf '%s\\n' '{partial}' '{nested}'; sleep 10"));
    say(&w, "om_m1", "看看现在怎样", 1_000);
    replied(&w, 1).await;
    let (_, told) = &replies(&w)[0];
    assert!(told.contains("这一轮超过 1 秒，已停下"), "{told}");
    assert!(told.contains("我先看看 doctor"), "what it had said: {told}");
    assert!(!told.contains("子任务在跑"), "not what a subagent said: {told}");
    assert!(w.finding("owner_chat").await.is_none(), "a turn ended at its bound is no finding");

    w.app.settings_set(Some("owner_chat_bound"), Some(1800)).await.unwrap();
    claude.then(2, "echo 'API Error: 401 token expired' >&2; exit 1");
    say(&w, "om_m2", "再试一次", 2_000);
    replied(&w, 2).await;
    let (to, told) = &replies(&w)[1];
    assert_eq!(to, "om_m2");
    assert!(told.contains("出错") && told.contains("401 token expired"), "{told}");
    let f = w.finding("owner_chat").await.expect("a finding");
    assert!(f.to_string().contains("401 token expired"), "{f}");

    // The next turn that goes well clears it.
    say(&w, "om_m3", "好了吗", 3_000);
    replied(&w, 3).await;
    assert!(w.finding("owner_chat").await.is_none());
}

#[tokio::test]
async fn with_no_owner_chat_dir_an_unquoted_message_gets_the_bot_s_reply_and_no_turn() {
    let (w, claude, _) = chatting().await;
    w.app.settings_set_given(Some("owner_chat_dir"), Some("")).await.unwrap();
    say(&w, "om_m1", "在吗", 1_000);
    w.tick().await;
    assert_eq!(replies(&w), vec![("om_m1".to_string(), "引用一张卡片回复，我才知道是哪件事".to_string())]);
    assert!(reactions(&w).is_empty());
    assert_eq!(claude.run(1).0, "");
    assert_eq!(w.doctor().await["owner_chat"]["off"].as_str().map(|s| s.contains("unset")), Some(true));
}

#[tokio::test]
async fn a_long_reply_is_sent_in_parts_each_within_what_a_feishu_post_holds() {
    let (w, claude, _) = chatting().await;
    let (first, second) = ("a".repeat(15_000), "b".repeat(10_000));
    claude.answers(Some(1), "s-1", &format!("{first}\n{second}"));
    say(&w, "om_m1", "写长一点", 1_000);
    replied(&w, 2).await;
    assert_eq!(replies(&w), vec![("om_m1".to_string(), first), ("om_m1".to_string(), second)]);
}

#[tokio::test]
async fn a_turn_that_ends_between_ticks_is_replied_at_once_not_at_the_next_tick() {
    let (w, claude, _) = chatting().await;
    w.app.settings_set(Some("tick_every"), Some(600)).await.unwrap();
    claude.hold(&w, 1);
    say(&w, "om_m1", "first", 1_000);
    w.tick().await;
    let stop = AtomicBool::new(false);
    let between = async {
        // The daemon ticked and waits for its next tick; the listeners print nothing more.
        w.until(async || w.clock.asleep() == 1).await;
        claude.release(1);
        let at = Instant::now();
        while replies(&w).is_empty() && at.elapsed() < Duration::from_secs(20) {
            tokio::time::sleep(Duration::from_millis(30)).await;
            w.clock.advance(100);
        }
        stop.store(true, Ordering::Relaxed);
        w.clock.advance(100);
    };
    let (ran, ()) =
        tokio::time::timeout(crate::fixture::STUCK, async { tokio::join!(w.app.run(&stop, None), between) })
            .await
            .expect("the daemon stops");
    assert_eq!(replies(&w), vec![("om_m1".to_string(), "好的，我看了。".to_string())]);
    assert_eq!(ran.unwrap()["ticks"], 1, "replied between ticks");
}
