//! Who may call the app's tools.

use crate::world::*;
use serde_json::{Value, json};

#[tokio::test]
async fn each_agent_reaches_only_its_own_tools() {
    let mut w = World::local().await;
    w.send("Go").await;
    let main = w.main_turn().await;
    main.call("spawn_task", json!({ "title": "t", "prompt": "x" }))
        .await
        .unwrap();
    let task = w.task_turn("t").await;
    let http = reqwest::Client::new();
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let status = |request: reqwest::RequestBuilder| async {
        let answer = request.json(&list).send().await.unwrap();
        answer.status().as_u16()
    };
    let url = &main.spec.mcp_url;
    assert!(url.starts_with("http://127.0.0.1:"));
    assert_eq!(status(http.post(url)).await, 401);
    assert_eq!(status(http.post(url).bearer_auth("wrong")).await, 401);
    let token = &main.spec.mcp_token;
    let from_a_page = http
        .post(url)
        .bearer_auth(token)
        .header("Origin", "https://evil.example");
    assert_eq!(status(from_a_page).await, 403);
    assert_eq!(status(http.post(url).bearer_auth(token)).await, 200);

    let names = async |token: &str| {
        let answer = http.post(url).bearer_auth(token).json(&list).send().await;
        let answer: Value = answer.unwrap().json().await.unwrap();
        let tools = answer["result"]["tools"].as_array().unwrap().clone();
        let names = tools
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string());
        names.collect::<Vec<_>>()
    };
    let (mains, tasks) = (names(token).await, names(&task.spec.mcp_token).await);
    assert!(mains.contains(&"spawn_task".to_string()) && tasks == ["ask_human", "submit_result"]);
    for tool in &mains {
        let args = json!({ "title": "x", "prompt": "x", "task_id": task.task(), "text": "x" });
        let refused = task.call(tool, args).await.unwrap_err();
        assert!(refused.contains("no tool named"), "{refused}");
    }
    for tool in &tasks {
        assert!(
            main.call(tool, json!({ "summary": "x", "question": "x" }))
                .await
                .is_err()
        );
    }
    // Mistakes in the arguments are explained.
    assert!(
        task.call("submit_result", json!({}))
            .await
            .unwrap_err()
            .contains("summary")
    );
    assert!(
        main.call("get_task", json!({ "task_id": "nope" }))
            .await
            .is_err()
    );
    let all = main.call("get_task", Value::Null).await.unwrap();
    assert!(all.contains(&task.task()));
}
