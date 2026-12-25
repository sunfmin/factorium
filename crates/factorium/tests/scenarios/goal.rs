//! A goal (docs/adr/0069-a-goal-is-kept-in-factorium-and-done-when-installed.md):
//! one thing the owner asked for and its issues, of any checkouts; how far it is
//! worked out from them each time it is asked, done once the owner can use it.

use factorium::{Filing, Part, Share};
use factorium_domain::issue::{Blocker, Open, Wait};
use serde_json::{Value, json};

use crate::fixture::{BackendCall, World, id, refused};

const WORDS: &str = "把登录页改得一眼就懂";

fn wait(s: &str) -> Wait {
    Wait::new(s.parse::<Blocker>().unwrap(), "needs its change")
}

fn part(s: &str) -> Part {
    s.parse().unwrap()
}

/// The issues `rows` names, in order.
fn issues(rows: &Value) -> Vec<&str> {
    rows.as_array().unwrap().iter().map(|r| r["issue"].as_str().unwrap()).collect()
}

/// The title and text of each card sent, oldest first, of those about a goal.
fn cards(w: &World) -> Vec<String> {
    let lark = w.host.programs.lark.lock().unwrap();
    lark.shown.iter().map(|(_, c)| c.to_string()).filter(|c| c.contains("目标")).collect()
}

async fn file(w: &World, checkout: &str, title: &str, waits: &[Wait]) {
    w.app.issue_add(checkout, title, "body", false, waits).await.unwrap();
}

async fn show(w: &World) -> Value {
    w.run().goal_show(1).await.unwrap()
}

/// `web` and `api`, a kit, the owner on Feishu.
async fn two_checkouts(w: &World) {
    w.checkout("web").await;
    w.checkout("api").await;
    w.kit().await;
    w.owner_set().await;
}

#[tokio::test]
async fn a_goal_over_two_checkouts_is_done_once_its_cuts_are_installed_and_told_once() {
    let w = World::new();
    two_checkouts(&w).await;
    file(&w, "web", "the form", &[]).await;
    file(&w, "web", "its errors", &[wait("1")]).await;
    file(&w, "api", "its answers", &[wait("web#1@cut")]).await;
    file(&w, "web", "busy", &[]).await;
    let parts = [part("web#1: 登录页只剩一个输入框"), part("web#2"), part("api#1")];
    let made = w.app.goal_add("登录页", WORDS, &parts).await.unwrap();
    assert_eq!((&made["goal"], &made["name"], &made["words"]), (&json!(1), &json!("登录页"), &json!(WORDS)));
    w.tick().await;
    w.tick().await;

    let g = show(&w).await;
    assert_eq!((&g["state"], &g["of"]), (&json!("open"), &json!(3)), "{g}");
    assert_eq!(issues(&g["under_way"]), ["web#1"]);
    assert_eq!(g["under_way"][0]["at"], "working");
    assert!(g["under_way"][0]["since"].is_i64(), "{g}");
    assert_eq!(issues(&g["waiting"]), ["web#2", "api#1"]);
    assert_eq!((&g["waiting"][0]["for"], &g["waiting"][0]["ahead"]), (&json!(["web#1"]), &json!(1)));
    assert_eq!((&g["waiting"][1]["for"], &g["waiting"][1]["ahead"]), (&json!(["web#1@cut"]), &json!(1)));
    assert_eq!((&g["asks"], &g["stuck"], &g["done"]), (&json!([]), &json!([]), &json!([])));
    let why = g["when"]["why"].as_str().unwrap();
    assert!(why.contains("too few landings") && g["when"]["from"].is_null(), "no time to go by: {g}");

    // An issue names its goal; doctor has a line for it.
    let goal = json!({ "goal": 1, "name": "登录页", "sees": "登录页只剩一个输入框" });
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["goal"], goal);
    let listed = w.app.issue_list(Some("web"), false).await.unwrap();
    assert_eq!((&listed[0]["goal"], &listed[2]["goal"]), (&goal, &Value::Null));
    let line = w.doctor().await["goals"][0].clone();
    assert_eq!((&line["goal"], &line["done"], &line["of"]), (&json!(1), &json!(0), &json!(3)), "{line}");

    // Landed, and its cut not made: not the owner's yet. `busy` keeps web from cutting.
    w.lands("web", 1, "a").await;
    let g = show(&w).await;
    assert_eq!((&g["under_way"][0]["issue"], &g["under_way"][0]["at"]), (&json!("web#1"), &json!("cut")), "{g}");
    let waits_for = |g: &Value| g["waiting"].as_array().unwrap().iter().map(|r| r["for"].clone()).collect::<Vec<_>>();
    assert_eq!(waits_for(&g), [json!(["web#1@cut"])], "landed, its cut not made: {g}");
    // A wait for a cut its checkout cannot be read to make does not move.
    let (repo, away) = (w.dir.join("repos/web"), w.dir.join("unavailable"));
    std::fs::rename(&repo, &away).unwrap();
    let unread = show(&w).await;
    std::fs::rename(&away, &repo).unwrap();
    let on_cut = unread["stuck"].as_array().unwrap().iter().find(|s| s["issue"] == "api#1").cloned();
    assert!(on_cut.is_some_and(|s| s["why"].as_str().unwrap().contains("web makes no cut")), "{unread}");
    w.lands("web", 2, "b").await;
    w.run().promote("web").await.unwrap();
    w.run().cut("web").await.unwrap();
    let g = show(&w).await;
    assert_eq!(issues(&g["done"]), ["web#1", "web#2"]);
    assert_eq!(waits_for(&g), [json!([])], "a closed issue meets every wait: {g}");
    w.tick().await;
    file(&w, "api", "busy too", &[]).await;
    w.tick().await;
    w.lands("api", 1, "c").await;
    w.tick().await;
    assert_eq!(show(&w).await["state"], "open", "every issue landed, api's cut not made");
    assert!(cards(&w).is_empty(), "{:?}", cards(&w));

    // The last landing still needs a cut even when git cannot read its declaration.
    let repo = w.dir.join("repos/api");
    let away = w.dir.join("unavailable");
    std::fs::rename(&repo, &away).unwrap();
    let missing = show(&w).await;
    std::fs::rename(&away, &repo).unwrap();
    assert_eq!(missing["state"], "open", "{missing}");
    assert_eq!(issues(&missing["stuck"]), ["api#1"]);
    assert_eq!(show(&w).await["state"], "open");

    w.advance(60);
    w.run().promote("api").await.unwrap();
    w.run().cut("api").await.unwrap();
    for _ in 0..3 {
        w.tick().await;
    }
    let g = show(&w).await;
    assert_eq!((&g["state"], g["done"].as_array().unwrap().len()), (&json!("done"), 3), "{g}");
    let told = cards(&w);
    assert_eq!(told.len(), 1, "told once: {told:?}");
    assert!(told[0].contains("登录页只剩一个输入框") && told[0].contains("1 小时"), "{told:?}");
    assert!(!told[0].contains("its errors"), "a line for each issue that said what he sees: {told:?}");
    assert_eq!(w.app.goal_list(false).await.unwrap(), json!([]), "done, no longer open");
    assert_eq!(w.app.goal_list(true).await.unwrap()[0]["state"], "done");
    assert_eq!(w.doctor().await["goals"], json!([]));
}

#[tokio::test]
async fn an_issue_closed_without_landing_holds_no_goal_and_one_waiting_for_it_does_not_move() {
    let w = World::new();
    w.checkout("web").await;
    w.owner_set().await;
    file(&w, "web", "the old form", &[]).await;
    file(&w, "web", "its errors", &[wait("1")]).await;
    file(&w, "web", "its help", &[wait("2")]).await;
    let parts = [part("web#1"), part("web#2"), part("web#3")];
    w.app.goal_add("登录页", WORDS, &parts).await.unwrap();
    w.app.issue_close("web", 1, "not wanted").await.unwrap();

    let g = show(&w).await;
    assert_eq!((issues(&g["done"]), &g["done"][0]["reason"]), (vec!["web#1"], &json!("not wanted")), "{g}");
    assert_eq!(issues(&g["stuck"]), ["web#2", "web#3"]);
    for s in g["stuck"].as_array().unwrap() {
        let why = s["why"].as_str().unwrap();
        assert!(why.contains("web#1") && why.contains("not wanted"), "{why}");
    }
    assert!(g["when"]["why"].as_str().unwrap().contains("does not move"), "{g}");

    // A finding for the watch; told the owner once, past the time the watch is given.
    w.tick().await;
    assert!(w.finding("goal:1").await.unwrap()["what"].as_str().unwrap().contains("web#2"));
    w.advance(3 * 60);
    w.tick().await;
    assert!(cards(&w).is_empty(), "the watch has its time: {:?}", cards(&w));
    for _ in 0..3 {
        w.advance(61);
        w.tick().await;
    }
    let told = cards(&w);
    assert_eq!(told.len(), 1, "told once: {told:?}");
    assert!(told[0].contains("没有进展") && told[0].contains("not wanted"), "{told:?}");

    w.app.issue_close("web", 2, "nor this").await.unwrap();
    w.app.issue_close("web", 3, "nor this").await.unwrap();
    assert_eq!(show(&w).await["state"], "done", "closed without landing, none holds it");
    w.advance(120);
    w.tick().await;
    let told = cards(&w);
    assert!(told.len() == 2 && told[1].contains("not wanted"), "each named with its reason: {told:?}");
    assert!(told[1].contains("6 小时"), "to its last close, not to when it is told: {told:?}");
}

#[tokio::test]
async fn what_waits_for_the_owner_is_an_ask_of_the_goal_and_holds_what_waits_for_it() {
    let w = World::new();
    w.checkout("web").await;
    w.app.issue_add("web", "pay for the font", "body", true, &[]).await.unwrap();
    file(&w, "web", "the title in it", &[wait("1")]).await;
    w.app.goal_add("字体", "换个好看的字体", &[part("web#1"), part("web#2")]).await.unwrap();
    let g = show(&w).await;
    assert_eq!((issues(&g["asks"]), issues(&g["stuck"])), (vec!["web#1"], vec!["web#2"]), "{g}");
    assert!(g["stuck"][0]["why"].as_str().unwrap().contains("waits for a person"), "{g}");
    let found = w.finding("goal:1").await.unwrap();
    assert_eq!(found["quiet"], true, "the owner's to answer, no round of the watch: {found}");
}

/// Shared waits form a graph with exponentially many paths. The second
/// goal shares its prerequisites with the first without sharing its parts.
#[tokio::test]
async fn shared_waits_keep_the_longest_chain_and_the_first_blocker() {
    let w = World::new();
    w.checkout("web").await;
    file(&w, "web", "first", &[]).await;
    file(&w, "web", "second", &[wait("1")]).await;
    for n in 3..=40 {
        file(&w, "web", &format!("part {n}"), &[wait(&(n - 1).to_string()), wait(&(n - 2).to_string())]).await;
    }
    w.app.goal_add("last", WORDS, &[part("web#40")]).await.unwrap();
    w.app.goal_add("previous", WORDS, &[part("web#39")]).await.unwrap();
    let goal = show(&w).await;
    assert_eq!(goal["waiting"][0]["ahead"], 39);
    assert_eq!(goal["stuck"], json!([]));
    w.app.issue_wait_for_human("web", 1, "which font").await.unwrap();
    let listed = w.run().goal_list(false).await.unwrap();
    assert_eq!(listed[0]["stuck"], json!(["web#40"]));
    assert_eq!(listed[1]["stuck"], json!(["web#39"]));
    assert!(show(&w).await["stuck"][0]["why"].as_str().unwrap().contains("web#1"));
}

/// The card of a goal that does not move names each issue's cause: one
/// waiting for what waits for the owner, and two waiting for each other.
#[tokio::test]
async fn a_goal_s_card_names_an_issue_waiting_for_the_owner_and_two_waiting_for_each_other() {
    let w = World::new();
    w.checkout("web").await;
    w.owner_set().await;
    file(&w, "web", "pay for the font", &[]).await;
    w.app.issue_wait_for_human("web", 1, "which font").await.unwrap();
    file(&w, "web", "the title in it", &[wait("1")]).await;
    file(&w, "web", "its size", &[]).await;
    file(&w, "web", "its weight", &[wait("3")]).await;
    w.app.issue_block("web", 3, "4".parse::<Blocker>().unwrap(), Some("needs its weight"), false).await.unwrap();
    let parts = [part("web#1"), part("web#2"), part("web#3"), part("web#4")];
    w.app.goal_add("字体", "换个好看的字体", &parts).await.unwrap();
    w.tick().await;
    for _ in 0..4 {
        w.advance(61);
        w.tick().await;
    }
    let told = cards(&w);
    assert_eq!(told.len(), 1, "told once: {told:?}");
    assert!(told[0].contains("**web#2** the title in it：在等 web#1，它在等你决定（which font）"), "{told:?}");
    for (it, title, on) in [("web#3", "its size", "web#4"), ("web#4", "its weight", "web#3")] {
        assert!(told[0].contains(&format!("**{it}** {title}：和 {on} 互相等")), "each names the other: {told:?}");
    }
}

/// An issue that waits for a circle of waits, outside it, is named by the
/// wait it has; only the circle's members are told they wait for each other.
#[tokio::test]
async fn a_goal_s_card_names_an_issue_waiting_for_a_circle_by_the_wait_it_has() {
    let w = World::new();
    w.checkout("web").await;
    w.owner_set().await;
    file(&w, "web", "its size", &[]).await;
    file(&w, "web", "its weight", &[wait("1")]).await;
    w.app.issue_block("web", 1, "2".parse::<Blocker>().unwrap(), Some("needs its weight"), false).await.unwrap();
    file(&w, "web", "the title in it", &[wait("1")]).await;
    // A circle of three: web#4 waits for web#5, web#5 for web#6, web#6 for web#4.
    file(&w, "web", "its colour", &[]).await;
    file(&w, "web", "its shade", &[wait("4")]).await;
    file(&w, "web", "its hue", &[wait("5")]).await;
    w.app.issue_block("web", 4, "6".parse::<Blocker>().unwrap(), Some("needs its hue"), false).await.unwrap();
    let parts = ["web#1", "web#2", "web#3", "web#4", "web#5", "web#6"].map(part);
    w.app.goal_add("字体", "换个好看的字体", &parts).await.unwrap();
    w.tick().await;
    for _ in 0..4 {
        w.advance(61);
        w.tick().await;
    }
    let told = cards(&w);
    assert_eq!(told.len(), 1, "told once: {told:?}");
    assert!(told[0].contains("**web#3** the title in it：在等 web#1，web#1 和 web#2 互相等"), "{told:?}");
    assert!(!told[0].contains("**web#3** the title in it：和"), "web#3 is not in the circle: {told:?}");
    let members = [
        ("web#1", "its size", "web#2"),
        ("web#2", "its weight", "web#1"),
        ("web#4", "its colour", "web#6"),
        ("web#5", "its shade", "web#4"),
        ("web#6", "its hue", "web#5"),
    ];
    for (it, title, on) in members {
        assert!(told[0].contains(&format!("**{it}** {title}：和 {on} 互相等")), "{it} is in a circle: {told:?}");
    }
}

#[tokio::test]
async fn a_worker_filing_from_a_goal_s_issue_says_whether_it_is_part_of_it() {
    let w = World::new();
    two_checkouts(&w).await;
    file(&w, "web", "the form", &[]).await;
    w.app.goal_add("登录页", WORDS, &[part("web#1")]).await.unwrap();
    w.tick().await;
    let worker = id(&w.worker_on("web", 1).await);
    let filing = |goal| Filing { independent: true, goal, ..Default::default() };
    let r = w.app.worker_file(worker, "api", "left over", "body", filing(None)).await.unwrap_err();
    assert_eq!(r.code, "part_unsaid", "{r}");
    for said in ["登录页", WORDS, "--goal part", "--goal beside"] {
        assert!(r.message.contains(said), "{said} not in: {}", r.message);
    }
    refused(w.app.issue_show("api", 1).await, "no_issue");

    let seen = Share::Part(Some("错误写在框下面".into()));
    let filed = w.app.worker_file(worker, "api", "left over", "body", filing(Some(&seen))).await.unwrap();
    assert_eq!(filed["goal"], json!({ "goal": 1, "name": "登录页", "sees": "错误写在框下面" }));
    let filed = w.app.worker_file(worker, "api", "a defect", "body", filing(Some(&Share::Beside))).await.unwrap();
    assert_eq!(filed["goal"], Value::Null);
    assert_eq!(show(&w).await["of"], 2);

    // Of no goal, nothing is asked, and there is none to be part of.
    w.app.goal_drop(1, "another page").await.unwrap();
    let r = w.app.worker_file(worker, "api", "more", "body", filing(Some(&Share::Part(None)))).await;
    refused(r, "no_goal");
    w.app.worker_file(worker, "api", "more", "body", filing(None)).await.unwrap();
}

/// `goal` as the command line reads it: each subcommand and its arguments.
#[tokio::test]
async fn an_issue_is_of_one_goal_or_none() {
    use crate::cli::Cli;
    use clap::Parser;
    let w = World::new();
    w.checkout("web").await;
    for t in ["one", "two", "three"] {
        file(&w, "web", t, &[]).await;
    }
    let goal = |args: &[&str]| {
        let line = ["factorium", "goal"].iter().chain(args);
        Box::pin(Cli::try_parse_from(line).unwrap().command.answer(&w.app, &factorium::Caller::Owner))
    };
    refused(goal(&["add", " ", "--words", WORDS]).await, "no_name");
    refused(goal(&["add", "登录页", "--words", ""]).await, "no_words");
    refused(goal(&["add", "登录页", "--words", WORDS, "web#9"]).await, "no_issue");
    goal(&["add", "登录页", "--words", WORDS, "web#1"]).await.unwrap();
    let other = goal(&["add", "首页", "--words", WORDS]).await.unwrap();
    assert_eq!((&other["goal"], &other["state"]), (&json!(2), &json!("open")), "no issue yet, not done: {other}");
    refused(goal(&["put", "2", "web#2", "web#1"]).await, "other_goal");
    assert_eq!(goal(&["show", "2"]).await.unwrap()["of"], 0, "all or none");
    assert_eq!(goal(&["take", "1", "web#1"]).await.unwrap()["of"], 0, "taken out");
    refused(goal(&["take", "1", "web#1"]).await, "not_in_goal");
    goal(&["put", "2", "web#1: 首页更快"]).await.unwrap();
    goal(&["put", "2", "web#1"]).await.unwrap();
    assert_eq!(w.app.issue_show("web", 1).await.unwrap()["goal"]["sees"], "首页更快", "its line stays");

    let open = || Open { checkout: "web".into(), title: "four".into(), body: "body".into(), ..Open::default() };
    refused(w.app.issue_file(open(), &[], None, Some((7, None))).await, "no_goal");
    refused(w.app.issue_show("web", 4).await, "no_issue");
    let filed = w.app.issue_file(open(), &[], None, Some((2, Some("搜索框".into())))).await.unwrap();
    assert_eq!(filed["goal"], json!({ "goal": 2, "name": "首页", "sees": "搜索框" }));

    let edited = goal(&["edit", "2", "--name", "新首页"]).await.unwrap();
    assert_eq!((&edited["name"], &edited["words"]), (&json!("新首页"), &json!(WORDS)));
    let edited = goal(&["edit", "2", "--words", "首页要快"]).await.unwrap();
    assert_eq!((&edited["name"], &edited["words"]), (&json!("新首页"), &json!("首页要快")));
    refused(goal(&["drop", "2", "--why", " "]).await, "no_reason");
    let dropped = goal(&["drop", "2", "--why", "改主意了"]).await.unwrap();
    assert_eq!((&dropped["state"], &dropped["dropped"]["why"]), (&json!("dropped"), &json!("改主意了")));
    refused(goal(&["put", "2", "web#2"]).await, "dropped");
    goal(&["put", "1", "web#1"]).await.unwrap();
    assert_eq!(issues_of(&goal(&["list"]).await.unwrap()), [1]);
    assert_eq!(issues_of(&goal(&["list", "--all"]).await.unwrap()), [1, 2], "the dropped one too");
    for bad in ["web", "web#0", "#1: x", "web#1x"] {
        assert!(bad.parse::<Part>().is_err(), "{bad}");
    }
}

fn issues_of(goals: &Value) -> Vec<u64> {
    goals.as_array().unwrap().iter().map(|g| g["goal"].as_u64().unwrap()).collect()
}

/// Five landings of 15 min each and their cut 10 min after: the time a goal is given is the
/// longest line of its waits, at that pace.
#[tokio::test]
async fn a_goal_s_time_is_its_longest_line_of_waits_at_its_checkouts_pace() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    for title in ["one", "two", "three", "four", "five", "busy"] {
        file(&w, "web", title, &[]).await;
        w.tick().await;
    }
    w.advance(15);
    for n in 1..=5 {
        w.lands("web", n, &format!("f{n}")).await;
    }
    // `busy` kept web from cutting until now.
    w.advance(10);
    w.run().promote("web").await.unwrap();
    w.run().cut("web").await.unwrap();
    w.app.issue_close("web", 6, "only kept it busy").await.unwrap();
    file(&w, "web", "the form", &[]).await;
    file(&w, "web", "its errors", &[wait("7")]).await;
    file(&w, "web", "apart", &[]).await;
    w.app.goal_add("登录页", WORDS, &[part("web#7"), part("web#8"), part("web#9")]).await.unwrap();
    let minutes = |g: &Value, k: &str| (g["when"][k].as_f64().unwrap() / 60_000.0).round();
    let g = show(&w).await;
    assert_eq!((minutes(&g, "from_ms"), minutes(&g, "to_ms")), (40.0, 40.0), "two issues and a cut: {g}");
    let when = &g["when"];
    assert_eq!(when["line"], json!(["web#7", "web#8", "web's cut"]));
    assert_eq!((&when["pace"][0]["checkout"], &when["pace"][0]["landings"]), (&json!("web"), &json!(5)), "{when}");

    // While its worker's session opens, its start not recorded yet, how long it has
    // taken is unknown: not counted from 1970, so not stuck.
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let (db, host, into) = (w.db.clone(), std::sync::Arc::downgrade(&w.host), seen.clone());
    w.host.programs.backend.on(BackendCall::Open, move |_: &str| {
        let g = crate::fixture::another(&db, &host.upgrade().unwrap(), |app| async move { app.goal_show(1).await });
        into.lock().unwrap().push(g.unwrap().unwrap());
    });
    w.tick().await;
    w.host.programs.backend.off(BackendCall::Open);
    let opening = seen.lock().unwrap().first().cloned().unwrap();
    assert_eq!(issues(&opening["under_way"]), ["web#7"], "{opening}");
    assert_eq!((&opening["under_way"][0]["since"], &opening["stuck"]), (&json!(null), &json!([])), "{opening}");
    assert_eq!(minutes(&opening, "to_ms"), 40.0, "as a fresh one: {opening}");

    // Under way, the time it has taken is taken off; past all of them, it is named.
    w.advance(5);
    let g = show(&w).await;
    assert_eq!(minutes(&g, "to_ms"), 35.0, "{g}");
    w.advance(11);
    let g = show(&w).await;
    assert!(issues(&g["stuck"]).contains(&"web#7"), "{g}");
    assert!(g["stuck"][0]["why"].as_str().unwrap().contains("longer than any"), "{g}");
    assert!(g["when"]["from"].is_null(), "{g}");

    // Past the watch's time, the owner's card says how long, against the longest landing.
    w.owner_set().await;
    w.tick().await;
    for _ in 0..4 {
        w.advance(61);
        w.tick().await;
    }
    let told = cards(&w);
    assert!(told.iter().any(|c| c.contains("**web#7** the form：已经做了 ")), "{told:?}");
    assert!(told.iter().any(|c| c.contains("最近 5 次最长的也只用了 ")), "{told:?}");
}

#[tokio::test]
async fn after_a_checkout_is_removed_a_goal_of_its_issues_alone_is_no_finding_and_starts_no_watch_round() {
    let w = World::new();
    w.checkout("web").await;
    w.kit().await;
    // A checkout with no `[cut]`, like boltdisplay: its landed issues stay done after removal.
    w.land_by_hand("web", "factorium.toml", "[gate]\nfast = \"true\"\n");
    file(&w, "web", "first", &[]).await;
    file(&w, "web", "second", &[]).await;
    file(&w, "web", "third", &[wait("2")]).await;
    w.app.goal_add("单仓目标", WORDS, &[part("web#1"), part("web#2"), part("web#3")]).await.unwrap();
    w.tick().await;
    w.lands("web", 1, "a").await;
    // Close #2 without landing so #3 would be stuck while listed.
    w.app.issue_close("web", 2, "not wanted").await.unwrap();
    assert_eq!(issues(&show(&w).await["done"]), ["web#1", "web#2"]);
    assert_eq!(issues(&show(&w).await["stuck"]), ["web#3"]);

    let removed = w.app.checkout_remove("web").await.unwrap();
    assert_eq!(removed["kept"]["goals"], json!([1]), "{removed}");

    let g = show(&w).await;
    assert_eq!(g["state"], "open", "{g}");
    assert_eq!(issues(&g["done"]), ["web#1", "web#2"], "landed issue of no-cut repo stays done: {g}");
    assert_eq!(g["stuck"], json!([]), "removed checkout's own issues are not stuck: {g}");
    assert_eq!(g["when"]["why"], "web is off the list", "{g}");

    w.advance(5);
    w.tick().await;
    assert!(w.finding("goal:1").await.is_none(), "no finding for goal of removed checkout alone");
    assert!(w.app.watch_next().await.unwrap()["episodes"]["goal:1"].is_null(), "no watch round opens");
}

#[tokio::test]
async fn a_goal_with_issues_of_a_removed_and_a_listed_checkout_still_goes_by_the_listed_one() {
    let w = World::new();
    two_checkouts(&w).await;
    file(&w, "web", "removed side", &[]).await;
    file(&w, "api", "listed side", &[]).await;
    file(&w, "api", "prereq", &[]).await;
    file(&w, "api", "blocked on api", &[wait("2")]).await;
    file(&w, "api", "waits on removed", &[wait("web#1")]).await;
    w.app.goal_add("跨仓目标", WORDS, &[part("web#1"), part("api#1"), part("api#3")]).await.unwrap();
    w.app.goal_add("跨仓阻塞", WORDS, &[part("api#4")]).await.unwrap();
    file(&w, "web", "waits on its removed sibling", &[wait("1")]).await;
    w.app.goal_add("移除的等待", WORDS, &[part("web#2")]).await.unwrap();
    w.app.checkout_remove("web").await.unwrap();

    // A removed part says what it waits for still, though it is not stuck.
    let g3 = w.app.goal_show(3).await.unwrap();
    assert_eq!((&g3["waiting"][0]["for"], &g3["stuck"]), (&json!(["web#1"]), &json!([])), "{g3}");

    // Still goes by api: no stuck from web#1, and `when` judges api alone.
    let g = show(&w).await;
    assert_eq!(g["stuck"], json!([]), "{g}");
    assert!(g["when"]["why"].as_str().unwrap().contains("api has"), "when goes by listed checkout: {g}");
    assert!(w.finding("goal:1").await.is_none(), "{g}");

    // When api's issue gets stuck, the goal IS a finding naming api's issue.
    w.app.issue_close("api", 2, "dropped").await.unwrap();
    let g = show(&w).await;
    assert_eq!(issues(&g["stuck"]), ["api#3"], "{g}");
    let found = w.finding("goal:1").await.expect("stuck on listed checkout is a finding");
    assert!(found["what"].as_str().unwrap().contains("api#3"), "{found}");

    // A listed issue explicitly waiting on an open issue of the removed checkout reports `removed`.
    let g2 = w.app.goal_show(2).await.unwrap();
    assert_eq!(issues(&g2["stuck"]), ["api#4"], "{g2}");
    assert_eq!(g2["stuck"][0]["cause"], json!({ "removed": { "on": "web#1" } }), "{g2}");
    w.tick().await;
    for _ in 0..4 {
        w.advance(61);
        w.tick().await;
    }
    assert!(cards(&w).iter().any(|c| c.contains("在等 web#1，它的 checkout web 已不在列表中")), "{:?}", cards(&w));
}

#[tokio::test]
async fn an_issue_that_landed_and_was_cut_before_removal_still_counts_as_done() {
    let w = World::new();
    two_checkouts(&w).await;
    file(&w, "web", "cut before removal", &[]).await;
    file(&w, "api", "finishes later", &[]).await;
    w.app.goal_add("先切后移", WORDS, &[part("web#1: web 已发布"), part("api#1: api 已发布")]).await.unwrap();

    w.tick().await;
    w.tick().await;
    w.lands("web", 1, "a").await;
    w.run().promote("web").await.unwrap();
    w.run().cut("web").await.unwrap();
    assert_eq!(issues(&show(&w).await["done"]), ["web#1"]);

    // Remove web and even delete its repo directory on disk.
    w.app.checkout_remove("web").await.unwrap();
    std::fs::remove_dir_all(w.dir.join("repos/web")).unwrap();

    let g = show(&w).await;
    assert_eq!(issues(&g["done"]), ["web#1"], "landed and cut before removal still counts as done: {g}");
    assert_eq!(g["done"][0]["finished"], true, "{g}");
    assert_eq!(g["stuck"], json!([]), "{g}");

    // Once api#1 lands and is cut, the whole goal is done.
    w.lands("api", 1, "b").await;
    w.run().promote("api").await.unwrap();
    w.run().cut("api").await.unwrap();
    let g = show(&w).await;
    assert_eq!((&g["state"], issues(&g["done"])), (&json!("done"), vec!["web#1", "api#1"]), "{g}");
}
