//! What is known about the limits of an account.

use crate::world::*;
use saihai_core::agent::*;
use saihai_core::model::*;
use std::sync::atomic::Ordering;
use tokio::sync::mpsc::unbounded_channel;
use tokio::sync::oneshot;

fn limit(name: &str, used_percent: Option<f64>, resets_at: Option<Millis>) -> Limit {
    Limit {
        name: name.into(),
        used_percent,
        resets_at,
        state: LimitState::Fine,
    }
}

async fn refresh(w: &World, kind: AgentKind) -> anyhow::Result<bool> {
    w.run(|engine| async move { engine.refresh_quota(kind).await })
        .await
}

#[tokio::test]
async fn limits_are_shared_and_kept() {
    let mut w = World::local().await;
    // Nobody is started only to be asked.
    assert!(!refresh(&w, AgentKind::Claude).await.unwrap());
    assert_eq!(w.agents.launches.load(Ordering::SeqCst), 0);
    assert!(w.now().quota.is_empty());

    w.send("hello").await;
    let main = w.main_turn().await;
    let error = refresh(&w, AgentKind::Claude).await.unwrap_err();
    assert!(error.to_string().contains("not signed in"), "{error}");
    assert!(w.now().quota.is_empty());

    // Asked in the middle of a turn, which goes on.
    let said = Quota {
        account: Some("Claude Max".into()),
        limits: Some(vec![limit("Weekly limit", Some(26.), Some(5))]),
        read_at: 1,
    };
    *w.agents.quota.lock() = Some(said.clone());
    assert!(refresh(&w, AgentKind::Claude).await.unwrap());
    let state = w.until("the limits", |s| !s.quota.is_empty()).await;
    assert_eq!(state.quota[&AgentKind::Claude], said);
    // Those of another agent are another matter.
    assert!(!refresh(&w, AgentKind::Codex).await.unwrap());
    assert!(!state.quota.contains_key(&AgentKind::Codex));

    // What the agent says by itself does not repeat whose account it is.
    let moved = vec![limit("Weekly limit", None, None)];
    main.emit(AgentEvent::Limits(moved.clone()));
    let state = w
        .until("the update", |s| {
            s.quota[&AgentKind::Claude].limits.as_ref() == Some(&moved)
        })
        .await;
    let quota = state.quota[&AgentKind::Claude].clone();
    assert_eq!(quota.account.as_deref(), Some("Claude Max"));
    assert!(quota.read_at > 1);
    main.end();
    w.quiet().await;
    assert!(!has_text(&w.conversation(), "limit"));

    w.restart().await;
    assert_eq!(w.now().quota[&AgentKind::Claude], quota);
    assert!(!refresh(&w, AgentKind::Claude).await.unwrap());
}

#[tokio::test]
async fn a_process_says_what_it_knows_of_its_limits() {
    isolate();
    let dir = tempfile::tempdir().unwrap();
    let launcher = AcpLauncher::new(dir.path().into());
    for (setting, known) in [("some", true), ("none", false)] {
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
            env: vec![("SAIHAI_FAKE_QUOTA".into(), setting.into())],
        };
        let (sender, _events) = unbounded_channel();
        let handle = launcher.launch(spec, sender).await.unwrap();
        let (sender, answer) = oneshot::channel();
        handle.ask_quota(sender);
        let quota = answer.await.unwrap().unwrap();
        assert!(quota.read_at > 0);
        if known {
            assert_eq!(quota.account.as_deref(), Some("Fake Max"));
            let expected = [
                limit("5-hour limit", Some(0.), Some(4_102_444_800_000)),
                limit("Weekly limit", None, None),
            ];
            assert_eq!(quota.limits.unwrap(), expected);
        } else {
            assert_eq!((quota.account, quota.limits), (None, None));
        }
    }
}

#[tokio::test]
async fn a_process_tells_when_its_limits_change() {
    let w = World::with_processes().await;
    w.send("こんにちは").await;
    let state = w
        .until("the update", |s| s.quota.contains_key(&AgentKind::Claude))
        .await;
    let limits = state.quota[&AgentKind::Claude].limits.as_ref().unwrap();
    assert_eq!(limits[0].used_percent, Some(5.));
    assert_eq!((limits[1].used_percent, limits[1].resets_at), (None, None));
    assert!(refresh(&w, AgentKind::Claude).await.unwrap());
    w.until("the account", |s| {
        s.quota[&AgentKind::Claude].account.as_deref() == Some("Fake Max")
    })
    .await;
}
