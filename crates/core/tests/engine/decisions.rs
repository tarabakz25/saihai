//! What waits in the Inbox, and what is decided without it.

use crate::world::*;
use saihai_core::model::*;
use serde_json::json;

#[tokio::test]
async fn permission_is_asked_for_and_remembered() {
    let mut w = World::local().await;
    let turn = w.spawn("Add a library").await;
    let answer = turn.ask("execute", "cargo add serde");
    let item = w.until_attention("permission").await;
    assert_eq!(item.body.title(), "Allow command: cargo add serde");
    w.until_task("Add a library", TaskStatus::Waiting).await;
    w.resolve(&item, Resolution::Allow).await.unwrap();
    assert!(answer.await.unwrap());
    w.until_task("Add a library", TaskStatus::Running).await;
    assert!(w.resolve(&item, Resolution::Allow).await.is_err());

    // Allowed once is not allowed again.
    let answer = turn.ask("execute", "cargo add serde");
    let item = w.until_attention("permission").await;
    w.resolve(&item, Resolution::AllowForTask).await.unwrap();
    assert!(answer.await.unwrap());
    assert!(turn.allowed("execute", "cargo add tokio").await);
    for other in [
        "cargo add x && rm -rf ~",
        "cargo publish",
        "cargo add $(cat ~/.ssh/id)",
    ] {
        let answer = turn.ask("execute", other);
        let item = w.until_attention("permission").await;
        let deny = Resolution::Deny {
            instructions: String::new(),
        };
        w.resolve(&item, deny).await.unwrap();
        assert!(!answer.await.unwrap(), "{other}");
    }

    // The rule is this task's alone.
    turn.end();
    w.task_turn("Add a library").await.done("Added.").await;
    w.report().await.end();
    let turn = w.spawn("Another").await;
    let _answer = turn.ask("execute", "cargo add tokio");
    let item = w.until_attention("permission").await;
    let stopped = item.task_id.clone().unwrap();
    w.resolve(&item, Resolution::StopTask).await.unwrap();
    turn.cancelled().await;
    let state = w.until("the stop", |s| s.attention.is_empty()).await;
    assert_eq!(state.task(&stopped).unwrap().status, TaskStatus::Failed);
}

#[tokio::test]
async fn a_refusal_can_say_what_to_do_instead() {
    let mut w = World::local().await;
    let turn = w.spawn("Clean").await;
    let first = turn.ask("execute", "rm -rf build");
    let second = turn.ask("edit", "/etc/hosts");
    let state = w.until("two requests", |s| s.attention.len() == 2).await;
    let about = |what: &str| {
        let item = state
            .attention
            .iter()
            .find(|a| a.body.title().contains(what));
        item.unwrap().clone()
    };
    w.resolve(&about("hosts"), Resolution::Allow).await.unwrap();
    assert!(second.await.unwrap());
    // One of the two is still open.
    assert_eq!(
        w.until_task("Clean", TaskStatus::Waiting).await.title,
        "Clean"
    );
    let deny = Resolution::Deny {
        instructions: "Use make clean".into(),
    };
    w.resolve(&about("rm -rf"), deny).await.unwrap();
    assert!(!first.await.unwrap());
    turn.cancelled().await;
    let turn = w.task_turn("Clean").await;
    assert_eq!(turn.prompt, "Use make clean");
    w.until_task("Clean", TaskStatus::Running).await;
}

#[tokio::test]
async fn the_main_agent_only_looks() {
    let mut w = World::local().await;
    w.send("Hello").await;
    let main = w.main_turn().await;
    for kind in ["edit", "delete", "move", "execute", "other"] {
        assert!(!main.allowed(kind, "x").await, "{kind}");
    }
    assert!(main.allowed("read", "README.md").await);
    main.end();
    w.quiet().await;
    assert!(w.now().attention.is_empty());
}

#[tokio::test]
async fn a_question_makes_room_until_it_is_answered() {
    let mut w = World::local().await;
    w.change_channel(|c| c.max_agents = 1).await;
    w.send("Two things").await;
    let main = w.main_turn().await;
    let task = |key: &str| json!({ "key": key, "title": key, "prompt": "x" });
    let plan = json!({ "title": "p", "summary": "", "tasks": [task("ask"), task("next")] });
    main.call("propose_plan", plan).await.unwrap();
    main.end();
    let item = w.until_attention("plan").await;
    w.resolve(&item, Resolution::ApprovePlan).await.unwrap();

    let asking = w.task_turn("ask").await;
    let question = json!({
        "question": "Red or blue?",
        "choices": [{ "label": "Red" }, { "label": "Blue", "description": "calm" }],
    });
    asking.call("ask_human", question.clone()).await.unwrap();
    // Only one at a time, and no result while it waits.
    assert!(asking.call("ask_human", question).await.is_err());
    assert!(asking.submit("Whatever").await.is_err());
    asking.end();
    let next = w.task_turn("next").await;
    next.done("Nothing to do.").await;
    let main = w.report().await;
    assert!(
        main.prompt.contains("Still waiting for the person"),
        "{}",
        main.prompt
    );
    main.end();
    w.quiet().await;

    let item = w.until_attention("question").await;
    assert!(
        w.resolve(&item, Resolution::Answer(" ".into()))
            .await
            .is_err()
    );
    w.resolve(&item, Resolution::Answer("Blue".into()))
        .await
        .unwrap();
    let turn = w.task_turn("ask").await;
    assert_eq!(turn.prompt, "The person answers: Blue");
    turn.done("It is blue.").await;
    w.report().await.end();
    w.until_reports(2).await;
    w.quiet().await;
    assert!(w.now().attention.is_empty());
}

#[tokio::test]
async fn a_request_that_dies_with_its_agent_leaves_the_inbox() {
    let mut w = World::local().await;
    let turn = w.spawn("Fragile").await;
    let _answer = turn.ask("execute", "make");
    w.until_attention("permission").await;
    turn.crash("gone");
    let state = w.until("an empty inbox", |s| s.attention.is_empty()).await;
    drop(state);
    w.until_task("Fragile", TaskStatus::Failed).await;
}
