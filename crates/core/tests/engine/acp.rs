//! Agents as real processes: `examples/fake_agent.rs`, over ACP.

use crate::world::*;
use saihai_core::agent::*;
use saihai_core::model::*;
use tokio::sync::mpsc::unbounded_channel;

fn tools(events: &[Event]) -> Vec<&ToolUse> {
    let mut tools = Vec::new();
    for event in events {
        if let Event::Tool(tool) = event {
            tools.push(tool);
        }
    }
    tools
}

#[tokio::test]
async fn a_process_carries_a_request_to_its_end() {
    let w = World::with_processes().await;
    w.send("挨拶を追加して。許可と質問も。").await;
    let item = w.until_attention("permission").await;
    let AttentionBody::Permission {
        subject, detail, ..
    } = &item.body
    else {
        unreachable!();
    };
    assert_eq!(subject, "cargo test --workspace");
    assert_eq!(detail, "変更を確かめるため");
    w.resolve(&item, Resolution::Allow).await.unwrap();
    let item = w.until_attention("question").await;
    w.resolve(&item, Resolution::Answer("シンプルな方式".into()))
        .await
        .unwrap();
    let report = w.until_reports(1).await.remove(0);
    assert!(report.title.ends_with("終わりました"), "{}", report.title);
    let state = w
        .until("a pull request", |s| s.tasks[0].pr_number.is_some())
        .await;
    let task = &state.tasks[0];
    assert_eq!(task.status, TaskStatus::Review);

    let log = w.log(&task.id);
    assert!(has_text(&log, "テストは通りました。"));
    let tools = tools(&log);
    let find = |title: &str| *tools.iter().find(|t| t.title.contains(title)).unwrap();
    assert_eq!(find("Read").title, "Read README.md");
    assert_eq!(find("cargo test").state, ToolState::Done);
    let file = format!("demo/{}.md", task.id);
    let edit = find("Edit");
    assert_eq!(edit.diffs[0].path, file);
    assert!(edit.diffs[0].additions > 0);
    assert_eq!(task.result.as_ref().unwrap().changed_files, [file]);
    let state = w
        .until("the usage", |s| {
            s.sessions.iter().all(|s| s.tokens_used > 0)
        })
        .await;
    assert!(state.attention.is_empty());
    assert!(has_text(
        &w.conversation(),
        "担当のエージェントに渡します。"
    ));
}

#[tokio::test]
async fn a_process_that_dies_is_started_again() {
    let w = World::with_processes().await;
    w.send("クラッシュするものを作って").await;
    let state = w.until("the crash", |s| s.reports.len() == 1).await;
    let task = &state.tasks[0];
    assert_eq!(task.status, TaskStatus::Failed);
    assert!(task.error.is_some());
    assert!(has_text(&w.log(&task.id), "これから落ちます。"));
    w.tell(task, "続けて").await.unwrap();
    w.until_task(&task.title, TaskStatus::Review).await;
    w.until_reports(2).await;

    // Stopping one that waits for permission.
    w.send("許可のいるものを追加して").await;
    let item = w.until_attention("permission").await;
    w.resolve(&item, Resolution::StopTask).await.unwrap();
    let id = item.task_id.unwrap();
    w.until("the end of the turn", |s| s.live.values().all(|l| !l.busy))
        .await;
    assert_eq!(
        w.now().task(&id).unwrap().error.as_deref(),
        Some("Stopped by you")
    );
    assert!(has_text(&w.log(&id), "Stopped."));
}

#[tokio::test]
async fn processes_work_through_a_plan() {
    let w = World::with_processes().await;
    w.send("計画を立てて").await;
    let item = w.until_attention("plan").await;
    w.resolve(&item, Resolution::ApprovePlan).await.unwrap();
    let state = w.until("a report", |s| s.reports.len() == 1).await;
    assert_eq!(state.reports[0].task_ids.len(), 4);
    assert!(state.tasks.iter().all(|t| t.pr_number.is_some()));
}

#[tokio::test]
async fn a_process_ends_with_its_handle() {
    isolate();
    let dir = tempfile::tempdir().unwrap();
    let spec = LaunchSpec {
        kind: AgentKind::Claude,
        access: Access::Write,
        permissions: Permissions::Auto,
        cwd: dir.path().into(),
        model: None,
        effort: None,
        instructions: String::new(),
        resume: None,
        // Nobody listens there.
        mcp_url: "http://127.0.0.1:1/mcp".into(),
        mcp_token: String::new(),
        env: vec![],
    };
    let launcher = AcpLauncher::new(dir.path().into());
    let (sender, mut events) = unbounded_channel();
    let handle = launcher.launch(spec.clone(), sender).await.unwrap();
    let session = handle.agent_session_id();
    let pid = session.split('-').nth(1).unwrap().to_string();
    let runs = || {
        let found = std::process::Command::new("kill")
            .args(["-0", &pid])
            .output();
        found.unwrap().status.success()
    };
    assert!(runs() && !handle.resumed());
    handle.prompt("x".into());
    let mut said = String::new();
    loop {
        match events.recv().await.unwrap() {
            AgentEvent::Text(text) => said.push_str(&text),
            AgentEvent::TurnEnded { cancelled } => break assert!(!cancelled),
            _ => {}
        }
    }
    assert!(said.contains("うまくいきませんでした"), "{said}");
    drop(handle);
    while events.recv().await.is_some() {}
    eventually("the process to end", || !runs()).await;

    let (sender, _events) = unbounded_channel();
    let resume = Some(session.clone());
    let handle = launcher
        .launch(LaunchSpec { resume, ..spec }, sender)
        .await
        .unwrap();
    assert!(handle.resumed() && handle.agent_session_id() == session);
}

#[tokio::test]
async fn an_agent_says_what_can_be_chosen() {
    isolate();
    let dir = tempfile::tempdir().unwrap();
    let launcher = AcpLauncher::new(dir.path().into());
    let usual = launcher.options(AgentKind::Claude, None).await.unwrap();
    let names: Vec<_> = usual.models.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["Default (recommended)", "Large", "Small"]);
    assert_eq!(usual.usual, "default");
    let efforts = &usual.efforts["default"];
    assert_eq!(efforts.usual, "default");
    // Handing work out is left to the app.
    assert!(efforts.offers.iter().all(|e| e.value != "ultra"));

    let small = launcher.options(AgentKind::Claude, Some("small".into()));
    let small = small.await.unwrap();
    assert_eq!(small.usual, "default");
    assert!(small.efforts["small"].offers.is_empty());
}

#[tokio::test]
async fn an_agent_without_the_auto_mode_asks_instead() {
    isolate();
    let dir = tempfile::tempdir().unwrap();
    let launcher = AcpLauncher::new(dir.path().into());
    for (refused, expected) in [("nothing", "auto"), ("auto", "acceptEdits")] {
        let spec = LaunchSpec {
            kind: AgentKind::Claude,
            access: Access::Write,
            permissions: Permissions::Auto,
            cwd: dir.path().into(),
            model: None,
            effort: None,
            instructions: String::new(),
            resume: None,
            mcp_url: "http://127.0.0.1:1/mcp".into(),
            mcp_token: String::new(),
            env: vec![("SAIHAI_FAKE_REFUSES".into(), refused.into())],
        };
        let (sender, mut events) = unbounded_channel();
        let handle = launcher.launch(spec, sender).await.unwrap();
        handle.prompt("mode".into());
        let mut said = String::new();
        loop {
            match events.recv().await.unwrap() {
                AgentEvent::Text(text) => said.push_str(&text),
                AgentEvent::TurnEnded { .. } => break,
                _ => {}
            }
        }
        assert_eq!(said.trim(), expected);
    }
}

#[tokio::test]
async fn an_agent_names_its_commands() {
    let w = World::with_processes().await;
    let launcher = AcpLauncher::new(w.dir.path().into());
    let asked = launcher.commands(AgentKind::Claude, &w.repo).await.unwrap();
    let names = |commands: &[SlashCommand]| {
        let named = commands.iter().map(|c| (c.name.clone(), c.skill));
        named.collect::<Vec<_>>()
    };
    let expected = [("/compact".to_string(), false), ("/tidy".to_string(), true)];
    assert_eq!(names(&asked), expected);

    // One that runs says so by itself.
    w.send("こんにちは").await;
    let state = w
        .until("the commands", |s| {
            s.commands(&w.channel.id, AgentKind::Claude).is_some()
        })
        .await;
    let known = state.commands(&w.channel.id, AgentKind::Claude).unwrap();
    assert_eq!(names(known), expected);
    w.until("an answer", |s| s.live.values().all(|live| !live.busy))
        .await;
    w.send("/compact").await;
    w.until("the notice", |_| {
        has_text(&w.conversation(), "/compact finished.")
    })
    .await;
}
