//! The owner's inbox on lightbox (docs/adr/0055): a daily card with the digest, a line a
//! project, no picture and no link; a project quiet past `inbox_quiet` only on Monday's; a
//! look at each review an agent waits on, at once and once; and a lightbox missing or
//! refusing, no card and doctor saying why. lightbox is the stand-in's (`fixture/lightbox.rs`).

use factorium::host::Clock;
use serde_json::{Value, json};

use crate::fixture::{OWNER, World};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;

/// A project of lightbox's inbox: `new` pictures waiting since `ago` (ms), and the reviews awaited.
fn project(name: &str, new: u64, since: i64, awaited: Value) -> Value {
    json!({
        "id": 1,
        "project": name,
        "pending": { "new": new, "changed": 0, "unjudged": 1 },
        "since": since / 1000,
        "awaited": awaited,
        "page": "/projects/1/inbox",
    })
}

fn inbox(w: &World, rows: Vec<Value>) {
    w.host.lightbox.lock().unwrap().inbox = rows;
}

/// Each card's header title and its text, oldest first.
fn cards(w: &World) -> Vec<(String, String)> {
    let lark = w.host.lark.lock().unwrap();
    lark.shown
        .iter()
        .map(|(_, c)| (c["header"]["title"]["content"].as_str().unwrap_or_default().to_string(), c.to_string()))
        .collect()
}

async fn owner_set(w: &World) {
    w.app.settings_set_given(Some("feishu_owner"), Some(OWNER)).await.unwrap();
}

#[tokio::test]
async fn the_inbox_card_goes_with_the_digest_a_line_a_project_and_a_quiet_one_only_on_monday() {
    let w = World::new();
    owner_set(&w).await;
    let now = w.clock.now();
    // Friday 17:00 at +09:00: today's digest is due.
    let fresh = project("github.com/sunfmin/rollmind", 4, now - 3 * HOUR, json!([]));
    let quiet = project("github.com/sunfmin/imealagent", 2, now - 20 * DAY, json!([]));
    inbox(&w, vec![fresh, quiet]);
    w.tick().await;
    let sent = cards(&w);
    assert_eq!(sent.len(), 1, "one inbox card: {sent:?}");
    let (title, card) = &sent[0];
    assert!(title.starts_with("待验收 · "), "{title}");
    assert!(card.contains("github.com/sunfmin/rollmind") && card.contains("5 张") && card.contains("3 小时"), "{card}");
    assert!(card.contains("回到电脑上 `lightbox open`"), "where he looks: {card}");
    assert!(!card.contains("127.0.0.1") && !card.contains("img_key") && !card.contains("/projects/"), "{card}");
    assert!(!card.contains("imealagent"), "a quiet project waits for Monday: {card}");

    w.advance(60);
    w.tick().await;
    assert_eq!(cards(&w).len(), 1, "once a day");

    // Monday 08:30 local: 2 days 15.5 hours on, a card each day before it.
    w.advance(2 * 24 * 60 + 14 * 60 + 30);
    w.tick().await;
    let sent = cards(&w);
    let monday = &sent.last().unwrap().1;
    assert!(monday.contains("github.com/sunfmin/imealagent 项目 3 张未看"), "the quiet one's line: {monday}");
    assert!(monday.contains("github.com/sunfmin/rollmind"), "{monday}");
    let doctor = w.doctor().await["reviews"].clone();
    let quiet: Vec<_> = doctor["projects"].as_array().unwrap().iter().map(|p| p["quiet"].clone()).collect();
    assert_eq!(quiet, [json!(false), json!(true)], "{doctor}");
    assert!(doctor["next"].is_string() && doctor["next_quiet"].is_string(), "{doctor}");
}

#[tokio::test]
async fn a_review_an_agent_waits_on_is_sent_at_once_and_once() {
    let w = World::new();
    owner_set(&w).await;
    w.tick().await;
    assert!(cards(&w).is_empty(), "nothing waits, nothing sent");
    let now = w.clock.now();
    let awaited = json!([{ "review": 7, "batch": 9, "since": (now - HOUR) / 1000 }]);
    inbox(&w, vec![project("github.com/sunfmin/lightbox", 3, now - HOUR, awaited)]);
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
    let w = World::new();
    owner_set(&w).await;
    let now = w.clock.now();
    let awaited = json!([{ "review": 1, "batch": 1, "since": now / 1000 }]);
    inbox(&w, vec![project("github.com/sunfmin/rollmind", 4, now - HOUR, awaited)]);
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
async fn a_wait_of_inbox_quiet_exactly_is_not_quiet_two_days_read_in_days_and_the_quiet_card_falls_on_monday() {
    let w = World::new();
    owner_set(&w).await;
    let now = w.clock.now();
    // inbox_quiet is 14 days: a project waiting exactly so long is not past it.
    let even = project("github.com/sunfmin/rollmind", 1, now - 14 * DAY, json!([]));
    let two = project("github.com/sunfmin/imealagent", 1, now - 48 * HOUR, json!([]));
    inbox(&w, vec![even, two]);
    // Friday 17:00 at +09:00, today's digest due: the next card is now, the next Monday's three days on.
    let reviews = w.doctor().await["reviews"].clone();
    assert_eq!(reviews["next"], json!(factorium_domain::when::utc(now)), "{reviews}");
    assert_eq!(reviews["next_quiet"], json!(factorium_domain::when::utc(now + 3 * DAY)), "{reviews}");
    let quiet: Vec<_> = reviews["projects"].as_array().unwrap().iter().map(|p| p["quiet"].clone()).collect();
    assert_eq!(quiet, [json!(false), json!(false)], "{reviews}");
    w.tick().await;
    let sent = cards(&w);
    assert_eq!(sent.len(), 1, "{sent:?}");
    let card = &sent[0].1;
    assert!(card.contains("github.com/sunfmin/rollmind"), "not quiet, on a Friday's card: {card}");
    assert!(card.contains("等了 2 天") && !card.contains("48 小时"), "two days read in days: {card}");
}

#[tokio::test]
async fn an_inbox_refused_once_the_digest_is_cut_loses_that_day_s_card_alone_and_doctor_says_why() {
    let w = World::new();
    w.checkout("web").await;
    w.app.issue_add("web", "One", "Decided (worker, for Felix): first\nChose: it", false, &[]).await.unwrap();
    owner_set(&w).await;
    let now = w.clock.now();
    let awaited = json!([{ "review": 7, "batch": 9, "since": now / 1000 }]);
    inbox(&w, vec![project("github.com/sunfmin/rollmind", 4, now - HOUR, awaited)]);
    w.host.lightbox.lock().unwrap().fault("inbox-refused", true);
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
    w.host.lightbox.lock().unwrap().fault("inbox-refused", false);
    w.advance(1);
    w.tick().await;
    let sent = cards(&w);
    assert!(sent.len() == 2 && sent[1].0.contains("agent 在等"), "the look alone: {sent:?}");
    // 08:30 local the next day, 15.5 hours on: the next digest's card.
    w.advance(15 * 60 + 30);
    w.tick().await;
    let sent = cards(&w);
    assert!(sent.len() == 3 && sent[2].0 == "待验收 · 2027-01-16", "the next day's card: {sent:?}");
}

#[test]
fn an_inbox_card_s_key_and_a_look_s_read_back_as_kept() {
    use factorium_domain::notice::Key;
    assert_eq!(Key::from(Key::Inbox(1_700_000_000_000).to_string()), Key::Inbox(1_700_000_000_000));
    assert_eq!(Key::from(Key::Look(7).to_string()), Key::Look(7));
}

#[tokio::test]
async fn text_items_waiting_are_counted_apart_from_the_pictures_and_an_older_lightbox_s_none_read_as_none() {
    let w = World::new();
    owner_set(&w).await;
    let now = w.clock.now();
    let mut texts = project("github.com/sunfmin/trot-cli", 0, now - HOUR, json!([]));
    texts["pending"] = json!({ "new": 0, "changed": 0, "unjudged": 0, "text": 2 });
    // An older lightbox's `pending`, without `text`.
    let older = project("github.com/sunfmin/rollmind", 4, now - HOUR, json!([]));
    let mut both = project("github.com/sunfmin/lightbox", 2, now - HOUR, json!([]));
    both["pending"]["text"] = json!(7);
    inbox(&w, vec![texts, older, both]);
    w.tick().await;
    let sent = cards(&w);
    assert_eq!(sent.len(), 1, "{sent:?}");
    let card = &sent[0].1;
    assert!(card.contains("**github.com/sunfmin/trot-cli**　2 条文字"), "text items, not 0 pictures: {card}");
    assert!(!card.contains("0 张"), "{card}");
    assert!(card.contains("**github.com/sunfmin/rollmind**　5 张 · "), "pictures alone: {card}");
    assert!(!card.contains("0 条文字"), "{card}");
    assert!(card.contains("**github.com/sunfmin/lightbox**　3 张 · 7 条文字"), "both, each counted: {card}");
    let projects = w.doctor().await["reviews"]["projects"].clone();
    let counts: Vec<_> =
        projects.as_array().unwrap().iter().map(|p| (p["pictures"].clone(), p["texts"].clone())).collect();
    assert_eq!(counts, [(json!(0), json!(2)), (json!(5), json!(0)), (json!(3), json!(7))], "{projects}");
}

#[tokio::test]
async fn an_inbox_with_cards_is_told_by_them_one_without_by_its_pictures_and_none_to_look_at_is_left_out() {
    let w = World::new();
    owner_set(&w).await;
    let now = w.clock.now();
    // lightbox 0.1.47: 565 pictures dealt into 17 cards, a flow or a screen each.
    let mut dealt = project("github.com/sunfmin/rollmind", 564, now - 3 * HOUR, json!([]));
    dealt["cards"] = json!(17);
    // An older lightbox, without `cards`.
    let older = project("github.com/sunfmin/imealagent", 4, now - HOUR, json!([]));
    // No card to look at and no review awaited.
    let mut none = project("github.com/sunfmin/chessmirror", 0, now - HOUR, json!([]));
    none["cards"] = json!(0);
    inbox(&w, vec![dealt, older, none]);
    w.tick().await;
    let sent = cards(&w);
    assert_eq!(sent.len(), 1, "{sent:?}");
    let card = &sent[0].1;
    assert!(card.contains("**github.com/sunfmin/rollmind**　17 组 · "), "its cards: {card}");
    assert!(!card.contains("565"), "not its pictures: {card}");
    assert!(card.contains("**github.com/sunfmin/imealagent**　5 张 · "), "an older lightbox's pictures: {card}");
    assert!(!card.contains("chessmirror"), "nothing to look at: {card}");
    assert!(card.contains("2 个项目等你看"), "{card}");
    let projects = w.doctor().await["reviews"]["projects"].clone();
    let told: Vec<_> =
        projects.as_array().unwrap().iter().map(|p| (p["to_look"].clone(), p["cards"].clone())).collect();
    assert_eq!(told, [(json!(17), json!(17)), (json!(5), json!(null)), (json!(0), json!(0))], "{projects}");
}

#[tokio::test]
async fn a_look_says_its_project_s_cards() {
    let w = World::new();
    owner_set(&w).await;
    let now = w.clock.now();
    let awaited = json!([{ "review": 3, "batch": 4, "since": (now - HOUR) / 1000 }]);
    let mut p = project("github.com/sunfmin/lightbox", 0, now - HOUR, awaited);
    p["cards"] = json!(0);
    p["pending"]["text"] = json!(2);
    let mut q = project(
        "github.com/sunfmin/rollmind",
        40,
        now - HOUR,
        json!([{ "review": 5, "batch": 6, "since": (now - HOUR) / 1000 }]),
    );
    q["cards"] = json!(6);
    inbox(&w, vec![p, q]);
    w.advance(1);
    w.tick().await;
    let looks: Vec<_> = cards(&w).into_iter().filter(|(t, _)| t.contains("agent 在等")).map(|(_, c)| c).collect();
    assert_eq!(looks.len(), 2, "{looks:?}");
    assert!(looks[0].contains("2 条文字待验收") && !looks[0].contains("0 组"), "{}", looks[0]);
    assert!(looks[1].contains("6 组待验收"), "{}", looks[1]);
}
