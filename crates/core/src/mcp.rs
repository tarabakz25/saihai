//! The MCP server built into the app. Agents reach it over loopback HTTP and
//! each session has its own token, which also decides what it may call.

use anyhow::Result;
use axum::{
    Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use parking_lot::RwLock;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// The name agents know the server by.
pub const SERVER_NAME: &str = "saihai";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Main,
    Task,
}

#[derive(Clone, Debug)]
pub struct Caller {
    pub session_id: String,
    pub role: Role,
}

/// Carries out the tools. Implemented by the engine.
#[async_trait::async_trait]
pub trait Tools: Send + Sync + 'static {
    /// The text of the answer. An error is shown to the agent, which may
    /// correct itself and try again.
    async fn call(&self, caller: &Caller, tool: &str, args: Value) -> Result<String>;
}

#[derive(Clone)]
pub struct McpServer {
    pub url: String,
    callers: Arc<RwLock<HashMap<String, Caller>>>,
}

#[derive(Clone)]
struct Shared {
    tools: Arc<dyn Tools>,
    callers: Arc<RwLock<HashMap<String, Caller>>>,
}

impl McpServer {
    pub async fn start(tools: Arc<dyn Tools>) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let url = format!("http://{}/mcp", listener.local_addr()?);
        let callers = Arc::new(RwLock::new(HashMap::new()));
        let app = Router::new()
            .route("/mcp", post(handle))
            .layer(DefaultBodyLimit::max(4 * 1024 * 1024))
            .with_state(Shared {
                tools,
                callers: callers.clone(),
            });
        tokio::spawn(async move {
            if let Err(error) = axum::serve(listener, app).await {
                tracing::error!(%error, "the MCP server stopped");
            }
        });
        Ok(Self { url, callers })
    }

    /// Admits a session and returns the token it must present.
    pub fn admit(&self, session_id: &str, role: Role) -> String {
        let token = uuid::Uuid::new_v4().simple().to_string();
        let mut callers = self.callers.write();
        callers.retain(|_, caller| caller.session_id != session_id);
        callers.insert(
            token.clone(),
            Caller {
                session_id: session_id.into(),
                role,
            },
        );
        token
    }
}

async fn handle(State(shared): State<Shared>, headers: HeaderMap, body: String) -> Response {
    // Browsers send Origin; agents do not. This keeps web pages out.
    if headers.contains_key("origin") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let caller = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .and_then(|token| shared.callers.read().get(token).cloned());
    let Some(caller) = caller else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Ok(message) = serde_json::from_str::<Value>(&body) else {
        let error = json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "invalid JSON" } });
        return (StatusCode::BAD_REQUEST, axum::Json(error)).into_response();
    };
    let Some(id) = message.get("id").filter(|id| !id.is_null()).cloned() else {
        return StatusCode::ACCEPTED.into_response();
    };
    let params = &message["params"];
    let result = match message["method"].as_str().unwrap_or_default() {
        "initialize" => json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
        }),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools_for(caller.role) }),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            let known = tools_for(caller.role)
                .iter()
                .any(|tool| tool["name"] == name);
            let answer = if known {
                let (name, args) = (name.to_string(), params["arguments"].clone());
                // On its own, because an agent that gives up waiting drops
                // this request, and a commit must not be cut off halfway.
                let call = async move { shared.tools.call(&caller, &name, args).await };
                match tokio::spawn(call).await {
                    Ok(answer) => answer,
                    Err(_) => Err(anyhow::anyhow!("the app could not carry this out")),
                }
            } else {
                Err(anyhow::anyhow!("there is no tool named {name}"))
            };
            let (text, failed) = match answer {
                Ok(text) => (text, false),
                Err(error) => (format!("{error:#}"), true),
            };
            json!({ "content": [{ "type": "text", "text": text }], "isError": failed })
        }
        other => {
            let error = json!({ "code": -32601, "message": format!("unknown method {other}") });
            return axum::Json(json!({ "jsonrpc": "2.0", "id": id, "error": error }))
                .into_response();
        }
    };
    axum::Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response()
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str], reads: bool) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        },
        "annotations": { "readOnlyHint": reads, "destructiveHint": false, "openWorldHint": false },
    })
}

fn task_properties() -> Value {
    json!({
        "title": { "type": "string", "description": "What will be different when this is done, in a few words." },
        "prompt": { "type": "string", "description": "Self-contained instructions. The agent sees nothing of this conversation." },
        "agent": { "type": "string", "enum": ["claude", "codex"], "description": "Leave out for the channel's default." },
        "files": { "type": "array", "items": { "type": "string" }, "description": "Files or directories it will change. Tasks that overlap never run at the same time." },
        "read_only": { "type": "boolean", "description": "True for research and review that change no files." },
        "issues": { "type": "array", "items": { "type": "integer" }, "description": "Numbers of the issues or pull requests this is about." },
    })
}

fn tools_for(role: Role) -> Vec<Value> {
    let strings = json!({ "type": "array", "items": { "type": "string" } });
    match role {
        Role::Main => {
            let mut planned = task_properties();
            planned["key"] = json!({ "type": "string", "description": "A short name other tasks can depend on, such as \"1\"." });
            planned["depends_on"] = json!({ "type": "array", "items": { "type": "string" }, "description": "Keys of tasks that must finish first." });
            vec![
                tool(
                    "propose_plan",
                    "Show the person a plan card. The app starts the tasks itself: at once for a single task, after approval for more. Use this for any request that needs two or more tasks.",
                    json!({
                        "title": { "type": "string", "description": "What the plan achieves, in a few words." },
                        "summary": { "type": "string", "description": "One or two sentences on how the work is split and why in this order." },
                        "tasks": { "type": "array", "minItems": 1, "items": {
                            "type": "object", "properties": planned, "required": ["key", "title", "prompt"], "additionalProperties": false,
                        } },
                    }),
                    &["title", "summary", "tasks"],
                    false,
                ),
                tool(
                    "spawn_task",
                    "Start one coding agent on one task and return its id at once. Only for requests that a single task covers.",
                    task_properties(),
                    &["title", "prompt"],
                    false,
                ),
                tool(
                    "message_task",
                    "Send further instructions to a task's agent. Also reopens a finished task.",
                    json!({ "task_id": { "type": "string" }, "text": { "type": "string" } }),
                    &["task_id", "text"],
                    false,
                ),
                tool(
                    "get_task",
                    "Read a task's state and result. Without an id, lists every task in this channel.",
                    json!({ "task_id": { "type": "string" } }),
                    &[],
                    true,
                ),
                tool(
                    "search_github",
                    "Search this repository's issues and pull requests by number, title or label.",
                    json!({
                        "query": { "type": "string" },
                        "kind": { "type": "string", "enum": ["issue", "pr"] },
                        "state": { "type": "string", "enum": ["open", "closed", "merged"] },
                    }),
                    &["query"],
                    true,
                ),
                tool(
                    "report",
                    "Show the person one report card for the tasks that just ended. Test results and pull requests are added by the app.",
                    json!({
                        "title": { "type": "string", "description": "The outcome, in a few words." },
                        "body": { "type": "string", "description": "What is different now, in a few sentences." },
                        "decisions": { "type": "array", "items": { "type": "string" }, "description": "What the person needs to decide, one question each." },
                        "out_of_scope": { "type": "array", "description": "Problems found outside the tasks, as issue drafts.", "items": {
                            "type": "object",
                            "properties": { "title": { "type": "string" }, "body": { "type": "string" } },
                            "required": ["title"], "additionalProperties": false,
                        } },
                    }),
                    &["title", "body"],
                    false,
                ),
            ]
        }
        Role::Task => vec![
            tool(
                "ask_human",
                "Ask the person a question you cannot answer from the code or your instructions. End your turn right after; the answer arrives as the next message.",
                json!({
                    "question": { "type": "string" },
                    "detail": { "type": "string", "description": "Why it matters, in a sentence or two." },
                    "choices": { "type": "array", "items": {
                        "type": "object",
                        "properties": { "label": { "type": "string" }, "description": { "type": "string" } },
                        "required": ["label"], "additionalProperties": false,
                    } },
                }),
                &["question"],
                false,
            ),
            tool(
                "submit_result",
                "Hand in the finished task. The app commits your changes and opens the pull request. End your turn right after.",
                json!({
                    "summary": { "type": "string", "description": "What is different now and why, for the pull request description. Markdown." },
                    "verification": { "type": "string", "description": "What you ran to check it and the result, such as \"cargo test: 38 passed\". Say so if you checked nothing." },
                    "open_points": { "type": "array", "items": { "type": "string" }, "description": "What is unfinished or uncertain." },
                    "out_of_scope": { "description": "Problems you noticed but did not fix.", "type": "array", "items": { "type": "string" } },
                    "changed_files": strings,
                    "commit_message": { "type": "string", "description": "In the style of this repository's history." },
                }),
                &["summary", "verification"],
                false,
            ),
        ],
    }
}
