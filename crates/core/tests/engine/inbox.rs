//! Notifications, review requests and faces from GitHub.

use crate::hub::REPO;
use crate::world::*;
use saihai_core::model::*;
use serde_json::json;

async fn notified() -> World {
    let w = World::new().await;
    w.hub().change(|data| {
        data.notifications = vec![
            ("1".into(), "PullRequest", 7, "review_requested", true),
            ("2".into(), "Issue", 42, "mention", true),
            ("3".into(), "Issue", 43, "comment", false),
        ];
        data.review_requests = vec![("other/lib".into(), 9, "Faster parsing".into())];
    });
    w.sync();
    w.until("the notifications", |s| s.github.notifications.len() == 3)
        .await;
    w
}

fn unread(state: &Snapshot) -> Vec<&str> {
    let all = state.github.notifications.iter();
    all.filter(|n| n.unread).map(|n| n.id.as_str()).collect()
}

async fn mark(w: &World, id: &'static str) -> anyhow::Result<()> {
    w.run(move |e| async move { e.mark_notification_read(id).await })
        .await
}

#[tokio::test]
async fn notifications_and_review_requests_arrive() {
    let w = notified().await;
    let now = w.now();
    let first = &now.github.notifications[0];
    assert_eq!((first.repo.as_str(), first.number), (REPO, Some(7)));
    assert_eq!(first.url, "https://github.com/me/app/pull/7");
    assert_eq!(unread(&now), ["1", "2"]);
    let request = &now.github.review_requests[0];
    assert_eq!((request.repo.as_str(), request.number), ("other/lib", 9));
    assert_eq!(request.kind, ItemKind::PullRequest);
    // It is not mixed up with what the channels hold.
    assert!(now.items.iter().all(|item| item.repo == REPO));
}

#[tokio::test]
async fn marking_a_notification_reaches_github() {
    let w = notified().await;
    mark(&w, "2").await.unwrap();
    w.until("the mark", |s| unread(s) == ["1"]).await;
    let sent = || w.hub().writes("PATCH /notifications/threads/2").len();
    assert_eq!(sent(), 1);
    // Once is enough.
    mark(&w, "2").await.unwrap();
    assert_eq!(sent(), 1);
}

#[tokio::test]
async fn a_mark_that_github_refuses_is_taken_back() {
    let w = notified().await;
    let refusal = json!({ "message": "No" });
    w.hub()
        .change(|data| data.refuse = vec![("PATCH /notifications".into(), 403, refusal)]);
    assert!(mark(&w, "1").await.is_err());
    w.until("the mark to go", |s| unread(s) == ["1", "2"]).await;
}

#[tokio::test]
async fn notifications_outlive_a_failure_and_a_restart() {
    let mut w = notified().await;
    let refusal = json!({ "message": "Resource not accessible" });
    w.hub()
        .change(|data| data.refuse = vec![("GET /notifications".into(), 403, refusal)]);
    w.sync();
    let state = w.until("the reason", |s| s.github.error.is_some()).await;
    assert_eq!(state.github.notifications.len(), 3);
    w.restart().await;
    assert_eq!(w.now().github.notifications.len(), 3);
    assert_eq!(w.now().github.review_requests.len(), 1);
}

#[tokio::test]
async fn faces_are_fetched_once_and_without_the_token() {
    let w = notified().await;
    let face = |login: &str| w.engine().face(login);
    assert_eq!(face("someone"), None);
    eventually("the face", || face("someone").is_some()).await;
    let picture = std::fs::read_to_string(face("someone").unwrap()).unwrap();
    assert_eq!(picture, "the face of someone");
    // One that no answer has named yet.
    face("dependabot[bot]");
    eventually("the other face", || face("dependabot[bot]").is_some()).await;
    assert_eq!(face("nobody"), None);
    assert_eq!(face(""), None);
}
