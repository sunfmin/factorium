//! An issue's rules read by the domain alone: the question it asks, and
//! who asked last (factorium#304: once a never-built unit test of
//! `issue.rs`; its block cases `tracker.rs` holds through `App`).

use factorium_domain::issue::{Asker, Author, History, IssueEvent, On, question};
use factorium_domain::notice::Start;
use factum::{By, Uuid};

#[test]
fn the_question_is_the_first_line_after_any_based_on_line() {
    assert_eq!(question("Based on proving 1a2b.\n\nShip it now?\nmore"), "Ship it now?");
    assert_eq!(question("\n  Ship it now?  \n"), "Ship it now?");
    assert_eq!(question("Based on proving 1a2b."), "");
}

#[test]
fn the_last_wait_for_a_person_names_when_and_who() {
    fn asked<const N: usize>(events: [(IssueEvent, i64, &str); N]) -> Option<(i64, Asker)> {
        let events = events.into_iter().map(|(e, at, by)| Ok((Uuid::now_v7(), e, at, By::Principal(by.into()))));
        History::read(events).unwrap().asked()
    }
    let (watch, owner) = ("watch", "owner");
    let opened = |waiting_for_human| IssueEvent::IssueOpened {
        checkout: "web".into(),
        number: 1,
        title: "t".into(),
        body: String::new(),
        waiting_for_human,
        why: None,
        tasks: Vec::new(),
        on: On::default(),
        decided: Vec::new(),
        urgent: false,
        ahead: false,
        filed: None,
        moved_from: None,
    };
    let wait = || IssueEvent::IssueWaitingForHuman { reason: "why".into() };
    assert_eq!(asked([(opened(true), 5, watch)]), Some((5, Asker::Added)));
    assert_eq!(asked([(opened(false), 5, owner), (wait(), 7, watch)]), Some((7, Asker::Watch)));
    let again = [(opened(true), 1, owner), (IssueEvent::IssueReadied, 2, owner), (wait(), 3, owner)];
    assert_eq!(asked(again), Some((3, Asker::Session)));

    // A factum action named "watch" is not the watch principal.
    let events = [
        Ok((Uuid::now_v7(), opened(false), 5, By::Principal(owner.into()))),
        Ok((Uuid::now_v7(), wait(), 7, By::Action(watch.into()))),
    ];
    let history = History::read(events.into_iter()).unwrap();
    assert_eq!(history.asked(), Some((7, Asker::Session)));
    assert_eq!(history.outcome(7), None);
    assert_eq!(history.filed_at, 5);
    assert_eq!(history.closed_at(), None);

    let commented =
        IssueEvent::IssueCommented { text: "x".into(), by: Author::Owner, at: None, conversation: None, decided: None };
    assert_eq!(asked([(opened(true), 1, owner), (commented, 2, watch)]), Some((1, Asker::Added)));
    assert_eq!(asked([(opened(true), 1, owner), (IssueEvent::IssueReadied, 2, owner)]), None);
}

#[test]
fn a_follow_starting_after_a_release_sees_no_holder_until_a_later_take() {
    let opened = IssueEvent::IssueOpened {
        checkout: "web".into(),
        number: 1,
        title: "t".into(),
        body: String::new(),
        waiting_for_human: false,
        why: None,
        tasks: Vec::new(),
        on: On::default(),
        decided: Vec::new(),
        urgent: false,
        ahead: false,
        filed: None,
        moved_from: None,
    };
    let (first, second, released) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    let events = [
        Ok((Uuid::now_v7(), opened.clone(), 1, By::Principal("owner".into()))),
        Ok((Uuid::now_v7(), IssueEvent::IssueTaken { worker: first }, 2, By::Principal("daemon".into()))),
        Ok((released, IssueEvent::IssueReleased, 3, By::Principal("daemon".into()))),
    ];
    let history = History::read(events.into_iter()).unwrap();
    assert_eq!(history.course(Start::Event(released)).unwrap().taken, None);

    let events = [
        Ok((Uuid::now_v7(), opened, 1, By::Principal("owner".into()))),
        Ok((Uuid::now_v7(), IssueEvent::IssueTaken { worker: first }, 2, By::Principal("daemon".into()))),
        Ok((released, IssueEvent::IssueReleased, 3, By::Principal("daemon".into()))),
        Ok((Uuid::now_v7(), IssueEvent::IssueTaken { worker: second }, 4, By::Principal("daemon".into()))),
    ];
    let history = History::read(events.into_iter()).unwrap();
    assert_eq!(history.course(Start::Event(released)).unwrap().taken, Some(second));
}

#[test]
fn an_issue_reference_reads_checkout_hash_number_and_refuses_anything_else() {
    use factorium_domain::issue::IssueRef;
    let read = IssueRef::parse("web#app#12").unwrap();
    assert_eq!((read.checkout.as_str(), read.number, read.to_string()), ("web#app", 12, "web#app#12".to_string()));
    for bad in ["web", "web#", "web#0", "web#x", "#3", "web#-1"] {
        let why = IssueRef::parse(bad).unwrap_err();
        assert!(why.contains("checkout#n"), "{bad}: {why}");
    }
    assert!(serde_json::from_value::<IssueRef>(serde_json::json!("web#0")).is_err(), "never issue 0");
}

/// `factorium issue add-mutants` files only for a range promoted without its mutants
/// (mutants.rs holds what it files then).
#[tokio::test]
async fn issue_add_mutants_of_a_checkout_that_missed_none_files_none() {
    let w = crate::fixture::World::new();
    w.checkout("web").await;
    let line = ["factorium", "issue", "add-mutants", "web"];
    let cli = <crate::cli::Cli as clap::Parser>::try_parse_from(line).unwrap();
    let said = Box::pin(cli.command.answer(&w.app, &factorium::Caller::Owner)).await;
    crate::fixture::refused(said, "no_range");
    assert!(w.app.issue_show("web", 1).await.is_err());
}
