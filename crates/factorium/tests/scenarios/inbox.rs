//! The owner's inbox on lightbox (docs/adr/0055): a daily card with the digest, a line for each
//! project with something new to him, no picture and no link, and none with nothing new; a
//! look at each review an agent waits on, at once and once; and a lightbox missing or
//! refusing, no card and doctor saying why. lightbox is the stand-in's (`fixture/lightbox.rs`).

use factorium::host::Clock;
use serde_json::{Value, json};

use crate::fixture::{MESSAGES, OWNER, TAPS, World, message, tap};

const HOUR: i64 = 3_600_000;

/// A project of lightbox's inbox, as lightbox answers it but for the fields factorium does not
/// read: `acted` comments acted on and `changed` aligned pictures changed, not looked at since;
/// 293 pictures never looked at; `text` items waiting; and the reviews awaited.
fn project(name: &str, [acted, changed, text]: [u64; 3], awaited: Value) -> Value {
    json!({
        "id": 1,
        "project": name,
        "pending": { "text": text },
        "awaited": awaited,
        "alignment": { "acted": acted, "changed": changed, "never": 293 },
        "page": "/?project=1",
    })
}

fn inbox(w: &World, rows: Vec<Value>) {
    w.host.programs.lightbox.lock().unwrap().inbox = rows;
}

/// Each card's header title and its text, oldest first.
fn cards(w: &World) -> Vec<(String, String)> {
    let lark = w.host.programs.lark.lock().unwrap();
    lark.shown
        .iter()
        .map(|(_, c)| (c["header"]["title"]["content"].as_str().unwrap_or_default().to_string(), c.to_string()))
        .collect()
}

#[tokio::test]
async fn the_inbox_card_goes_with_the_digest_a_line_for_each_project_with_something_new_each_part_only_when_there_is_some()
 {
    let w = World::tokyo();
    w.owner_set().await;
    let rows = [
        ("example.com/all", [3, 2, 1], "你提的意见改好了 3 处 · 已对齐的画面变了 2 处 · 1 条文字等你选"),
        ("example.com/acted", [4, 0, 0], "你提的意见改好了 4 处"),
        ("example.com/changed", [0, 5, 0], "已对齐的画面变了 5 处"),
        ("example.com/text", [0, 0, 6], "6 条文字等你选"),
    ];
    let mut answered: Vec<_> = rows.iter().map(|(name, new, _)| project(name, *new, json!([]))).collect();
    answered.push(project("example.com/never", [0, 0, 0], json!([])));
    inbox(&w, answered);
    // Friday 17:00 at +09:00: today's digest is due.
    w.tick().await;
    let sent = cards(&w);
    assert_eq!(sent.len(), 1, "one inbox card: {sent:?}");
    let (title, card) = &sent[0];
    assert!(title.starts_with("lightbox 有新内容 · "), "{title}");
    let lines: Vec<_> = rows.iter().map(|(name, _, said)| format!("**{name}**　{said}")).collect();
    let text = format!("{}\n回到电脑上 `lightbox open`", lines.join("\n"));
    assert!(card.contains(&json!(text).to_string()), "these lines, and where he looks: {card}");
    assert!(card.contains("4 个项目"), "{card}");
    assert!(!card.contains("127.0.0.1") && !card.contains("img_key") && !card.contains("/?project"), "{card}");

    let reviews = w.doctor().await["reviews"].clone();
    let shown = |(name, [acted, changed, texts], _): &(&str, [u64; 3], &str)| json!({ "project": name, "acted": acted, "changed": changed, "texts": texts, "awaited": [] });
    assert_eq!(reviews["projects"], json!(rows.iter().map(shown).collect::<Vec<_>>()), "{reviews}");
    assert!(reviews["next"].is_string(), "{reviews}");

    w.advance(60);
    w.tick().await;
    assert_eq!(cards(&w).len(), 1, "once a day");
}

#[tokio::test]
async fn with_nothing_new_no_inbox_card_goes_however_many_pictures_were_never_looked_at() {
    let w = World::tokyo();
    w.owner_set().await;
    inbox(&w, vec![project("github.com/sunfmin/chessmirror", [0, 0, 0], json!([]))]);
    w.tick().await;
    assert!(cards(&w).is_empty(), "{:?}", cards(&w));
    assert_eq!(w.doctor().await["reviews"]["projects"], json!([]));
    // The next day's digest, with no project in the inbox at all.
    inbox(&w, vec![]);
    w.advance(24 * 60);
    w.tick().await;
    assert!(cards(&w).is_empty(), "{:?}", cards(&w));
}

#[tokio::test]
async fn a_look_says_what_is_new_in_its_project_and_nothing_of_it_when_nothing_is() {
    let w = World::tokyo();
    w.owner_set().await;
    let awaited = |review: u64| json!([{ "review": review, "batch": 4, "since": (w.clock.now() - 48 * HOUR) / 1000 }]);
    let some = project("github.com/sunfmin/lightbox", [1, 0, 2], awaited(3));
    inbox(&w, vec![some, project("github.com/sunfmin/rollmind", [0, 0, 0], awaited(5))]);
    w.tick().await;
    let (looks, daily): (Vec<_>, Vec<_>) = cards(&w).into_iter().partition(|(t, _)| t.contains("agent 在等"));
    assert_eq!(looks.len(), 2, "{looks:?}");
    assert!(looks[0].1.contains("这个项目</font>　你提的意见改好了 1 处 · 2 条文字等你选"), "{}", looks[0].1);
    assert!(!looks[1].1.contains("这个项目"), "{}", looks[1].1);
    assert!(looks[1].1.contains("（2 天）"), "two days read in days: {}", looks[1].1);
    // The daily card: a review awaited alone is nothing new, and was sent already.
    assert!(daily.len() == 1 && !daily[0].1.contains("rollmind"), "{daily:?}");
}

#[test]
fn an_inbox_card_and_a_look_kept_before_their_counts_changed_still_read() {
    use factorium_domain::notice::Notice;
    let counts = json!({ "project": "example.com/web", "pictures": 5, "cards": 2, "texts": 1 });
    let mut waiting = counts.clone();
    (waiting["since"], waiting["awaited"]) = (json!(1), json!([]));
    let mut look = counts;
    look["awaited"] = json!({ "review": 7, "batch": 9, "since": 1 });
    let Notice::Inbox(i) =
        serde_json::from_value(json!({ "Inbox": { "at": 1, "lines": [waiting], "quiet": [] } })).unwrap()
    else {
        panic!("an inbox card")
    };
    assert_eq!((i.lines[0].new.acted, i.lines[0].new.changed, i.lines[0].new.texts), (0, 0, 1));
    let Notice::Look(l) = serde_json::from_value(json!({ "Look": look })).unwrap() else { panic!("a look") };
    assert_eq!((l.awaited.review, l.new.texts), (7, 1));
}

#[tokio::test]
async fn a_review_an_agent_waits_on_is_sent_at_once_and_once() {
    let w = World::tokyo();
    w.owner_set().await;
    w.tick().await;
    assert!(cards(&w).is_empty(), "nothing waits, nothing sent");
    let now = w.clock.now();
    let awaited = json!([{ "review": 7, "batch": 9, "since": (now - HOUR) / 1000 }]);
    inbox(&w, vec![project("github.com/sunfmin/lightbox", [0, 0, 0], awaited)]);
    w.advance(1);
    w.tick().await;
    let sent = cards(&w);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].0.contains("agent 在等") && sent[0].1.contains("batch 9"), "{sent:?}");
    assert!(sent[0].1.contains("github.com/sunfmin/lightbox"), "{sent:?}");
    w.advance(1);
    w.tick().await;
    w.run().tick().await.unwrap();
    assert_eq!(cards(&w).len(), 1, "once, across a restart");
    assert_eq!(w.doctor().await["reviews"]["projects"][0]["awaited"], json!([7]));
}

#[tokio::test]
async fn with_lightbox_missing_no_inbox_card_goes_and_doctor_says_why() {
    let w = World::tokyo();
    w.owner_set().await;
    let now = w.clock.now();
    let awaited = json!([{ "review": 1, "batch": 1, "since": now / 1000 }]);
    inbox(&w, vec![project("github.com/sunfmin/rollmind", [4, 0, 0], awaited)]);
    w.host.missing.lock().unwrap().push("lightbox".into());
    let t = w.tick().await;
    assert!(cards(&w).is_empty(), "{:?}", t.notices);
    let doctor = w.doctor().await;
    let why = doctor["notices"]["inbox"].as_str().unwrap_or_default();
    assert!(why.contains("lightbox is not on PATH"), "{}", doctor["notices"]);
    assert_eq!(doctor["reviews"]["why"], why, "{}", doctor["reviews"]);
    assert!(doctor["findings"].to_string().find("lightbox").is_none(), "no finding: {}", doctor["findings"]);
}

#[tokio::test]
async fn an_inbox_refused_once_the_digest_is_cut_loses_that_day_s_card_alone_and_doctor_says_why() {
    let w = World::tokyo();
    w.checkout("web").await;
    w.app.issue_add("web", "One", "Decided (worker, for Felix): first\nChose: it", false, &[]).await.unwrap();
    w.owner_set().await;
    let now = w.clock.now();
    let awaited = json!([{ "review": 7, "batch": 9, "since": now / 1000 }]);
    inbox(&w, vec![project("github.com/sunfmin/rollmind", [4, 0, 0], awaited)]);
    w.host.programs.fault("inbox-refused", true);
    let t = w.tick().await;
    assert!(t.notices.iter().any(|n| n["parts"] == 1), "the digest is cut: {:?}", t.notices);
    let sent = cards(&w);
    assert!(sent.len() == 1 && sent[0].1.contains("D1"), "the digest alone: {sent:?}");
    // lightbox's words, which it says on stdout alone.
    let doctor = w.doctor().await;
    let why = doctor["reviews"]["why"].as_str().unwrap_or_default();
    assert!(why.starts_with("`lightbox inbox` failed: ") && why.contains("file is not a database"), "{why}");
    assert_eq!(doctor["notices"]["inbox"], why, "{}", doctor["notices"]);
    assert!(!doctor["findings"].to_string().contains("lightbox"), "no finding: {}", doctor["findings"]);

    // It answers again: the look goes at once, the day's card no more.
    w.host.programs.fault("inbox-refused", false);
    w.advance(1);
    w.tick().await;
    let sent = cards(&w);
    assert!(sent.len() == 2 && sent[1].0.contains("agent 在等"), "the look alone: {sent:?}");
    // 08:30 local the next day, 15.5 hours on: the next digest's card.
    w.advance(15 * 60 + 30);
    w.tick().await;
    let sent = cards(&w);
    assert!(sent.len() == 3 && sent[2].0 == "lightbox 有新内容 · 2027-01-16", "the next day's card: {sent:?}");
}

#[test]
fn an_inbox_card_s_key_and_a_look_s_read_back_as_kept() {
    use factorium_domain::notice::Key;
    assert_eq!(Key::from(Key::Inbox(1_700_000_000_000).to_string()), Key::Inbox(1_700_000_000_000));
    assert_eq!(Key::from(Key::Look(7).to_string()), Key::Look(7));
}

#[tokio::test]
async fn the_inbox_card_refuses_an_issue_tap_and_a_quoted_reply() {
    let w = World::tokyo();
    w.owner_set().await;
    inbox(&w, vec![project("example.com", [1, 0, 0], json!([]))]);
    w.tick().await;
    let id = &w.cards()[0].0;
    assert!(w.feed(TAPS, &tap("wrong", id, json!({"act": "ready", "issue": "web#1"}), None)));
    assert!(w.feed(MESSAGES, &message("om_in", OWNER, Some(id), "go ahead", 2)));
    w.tick().await;
    assert_eq!(w.replies(), [("om_in".into(), "这张卡片不收回复".into())]);
    let lark = w.host.programs.lark.lock().unwrap();
    let note = "<font color='red'>没有做：web#1 不在这张卡片上</font>";
    let card = json!({"body": {"elements": [{"tag": "markdown", "content": note}]}});
    assert_eq!(lark.answered, [("c-wrong".into(), card)]);
}
