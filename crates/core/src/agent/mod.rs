//! Running coding agents.
//!
//! The engine only knows the traits in this file. How an agent is really
//! reached (ACP today) stays behind them.

mod acp;
mod install;

pub use acp::AcpLauncher;
pub(crate) use acp::clip;

use crate::model::{AgentKind, ToolUse};
use anyhow::Result;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// The main agent: reads the repository and uses the app's tools.
    Look,
    /// A task that changes no files. Commands beyond reading are asked for.
    Research,
    /// A task that edits its own worktree. Anything else is asked for.
    Write,
}

#[derive(Clone, Debug)]
pub struct LaunchSpec {
    pub kind: AgentKind,
    pub access: Access,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub instructions: String,
    /// The agent-side session to pick up again, when there is one.
    pub resume: Option<String>,
    pub mcp_url: String,
    pub mcp_token: String,
    pub env: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PermissionRequest {
    pub id: String,
    pub title: String,
    pub kind: String,
    /// The command line, or the paths, it is about.
    pub subject: String,
    pub detail: String,
    /// The tool belongs to the app's own MCP server.
    pub own_tool: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AgentEvent {
    Text(String),
    Thinking,
    Tool(ToolUse),
    Permission(PermissionRequest),
    Usage {
        used: u64,
        size: u64,
    },
    /// The turn ended normally, or because it was cancelled.
    TurnEnded {
        cancelled: bool,
    },
    TurnFailed(String),
    /// The process is gone. Nothing follows.
    Exited(String),
}

pub trait AgentHandle: Send + Sync {
    /// The agent's own id for the session.
    fn agent_session_id(&self) -> String;
    /// Whether the conversation named by [`LaunchSpec::resume`] was picked up.
    fn resumed(&self) -> bool;
    fn prompt(&self, text: String);
    /// Ends the current turn; `TurnEnded` still follows.
    fn cancel(&self);
    fn answer(&self, request_id: &str, allow: bool);
}

#[async_trait::async_trait]
pub trait Launcher: Send + Sync + 'static {
    /// Starts an agent. The process ends when the handle is dropped.
    async fn launch(
        &self,
        spec: LaunchSpec,
        events: UnboundedSender<AgentEvent>,
    ) -> Result<Arc<dyn AgentHandle>>;
}
