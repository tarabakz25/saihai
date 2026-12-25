//! The app is killed, and started again on the same data.

use crate::world::*;
use saihai_core::model::*;
use saihai_core::{Engine, EngineOptions};
use serde_json::json;

#[tokio::test]
async fn work_goes_on_after_a_restart() {
    let mut w = World::local().await;
    w.send("Three things").await;
    let main = w.main_turn().await;
    let task = |key: &str| json!({ "key": key, "title": key, "prompt": "x" });
    let tasks = [task("busy"), task("asks"), task("wants")];
    let plan = json!({ "title": "p", "summary": "", "tasks": tasks });
    main.call("propose_plan", plan).await.unwrap();
    main.end();
    w.until_attention("plan").await;

    // A plan waits through a restart.
    w.quiet().await;
    w.restart().await;
    let item = w.until_attention("plan").await;
    w.resolve(&item, Resolution::ApprovePlan).await.unwrap();

    let busy = w.task_turn("busy").await;
    busy.write("half.txt", "half\n");
    let asks = w.task_turn("asks").await;
    asks.call("ask_human", json!({ "question": "Really?" }))
        .await
        .unwrap();
    asks.end();
    let wants = w.task_turn("wants").await;
    let _answer = wants.ask("execute", "make");
    w.until("both", |s| {
        s.attention.len() == 2 && s.live.values().filter(|l| l.busy).count() == 2
    })
    .await;
    let old = busy.session.clone();
    w.restart().await;

    let turn = w.task_turn("busy").await;
    assert_eq!((turn.session.clone(), turn.resumed), (old, true));
    assert!(turn.prompt.contains("was restarted"), "{}", turn.prompt);
    assert!(turn.spec.cwd.join("half.txt").exists());
    turn.done("Done.").await;
    // The request died with its agent; the agent is told so and asks again.
    let wants = w.task_turn("wants").await;
    assert!(wants.prompt.contains("did not finish"));
    wants.done("Done without.").await;
    let item = w.until_attention("question").await;
    assert_eq!(w.now().attention.len(), 1);
    w.resolve(&item, Resolution::Answer("Yes".into()))
        .await
        .unwrap();
    let asks = w.task_turn("asks").await;
    assert_eq!(asks.prompt, "The person answers: Yes");
    asks.done("Done.").await;
    let mut reports = 0;
    let mut reported = 0;
    while reported < 3 {
        w.report().await.end();
        reports += 1;
        let all = w.until_reports(reports).await;
        reported = all.iter().map(|r| r.task_ids.len()).sum();
    }
    assert_eq!(reported, 3);
    w.quiet().await;
}

#[tokio::test]
async fn an_agent_without_its_memory_is_told_everything() {
    let mut w = World::local().await;
    let turn = w.spawn("Memory").await;
    turn.say("I began with the door.");
    turn.emit(saihai_core::agent::AgentEvent::Thinking(String::new()));
    let state = w.until("the task", |s| s.tasks.len() == 1).await;
    let task = state.tasks[0].id.clone();
    let session = state.tasks[0].session_id.clone().unwrap();
    turn.emit(saihai_core::agent::AgentEvent::Tool(ToolUse {
        id: "1".into(),
        title: "Read door.rs".into(),
        kind: "read".into(),
        state: ToolState::Done,
        detail: String::new(),
        diffs: vec![],
    }));

    w.until("the log", |s| {
        s.live.get(&session).is_some_and(|l| l.revision >= 3)
    })
    .await;
    assert!(has_text(&w.log(&task), "the door"));
    w.agents
        .forget
        .store(true, std::sync::atomic::Ordering::SeqCst);
    w.restart().await;
    let turn = w.task_turn("Memory").await;
    assert!(!turn.resumed);
    assert!(turn.prompt.contains("Do Memory.") && turn.prompt.contains("the door"));
    assert!(turn.prompt.contains("was restarted"));
}

#[tokio::test]
async fn messages_to_the_main_agent_are_not_lost() {
    let mut w = World::local().await;
    w.send("First").await;
    let first = w.main_turn().await;
    w.send("Second").await;
    w.until_kept("Second").await;
    drop(first);
    w.restart().await;
    let main = w.main_turn().await;
    assert!(main.prompt.contains("was restarted") && main.prompt.contains("Second"));
    main.end();
    w.quiet().await;
}

#[tokio::test]
async fn a_result_is_published_even_if_the_app_ends_first() {
    let mut w = World::new().await;
    let turn = w.spawn("Late").await;
    turn.write("a.txt", "a\n");
    let path = "POST /repos/me/app/pulls".to_string();
    w.hub().change(|data| data.stall.push(path));
    turn.done("Done.").await;
    eventually("the request", || w.hub().change(|data| data.stalled) > 0).await;
    // It is neither reported nor up for review before that.
    let state = w
        .until("the result", |s| s.tasks[0].status == TaskStatus::Review)
        .await;
    assert!(state.reviews.is_empty() && !state.tasks[0].reported);
    w.stop_engine().await;
    w.hub().change(|data| data.stall.clear());
    w.restart().await;
    w.until("a pull request", |s| s.tasks[0].pr_number.is_some())
        .await;
    w.report().await.end();
    assert_eq!(w.until_reports(1).await.len(), 1);
}

#[tokio::test]
async fn only_one_app_works_on_the_same_data() {
    let w = World::local().await;
    let home = w.engine().home().to_path_buf();
    let second = Engine::start(EngineOptions::new(home)).await;
    assert!(
        second
            .err()
            .unwrap()
            .to_string()
            .contains("already running")
    );
}
