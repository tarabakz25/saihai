//! Running coding agents.
//!
//! The engine only knows the traits in this file. How an agent is really
//! reached (ACP today) stays behind them.

mod acp;
mod install;
mod quota;

pub use acp::AcpLauncher;
pub(crate) use acp::clip;

use crate::model::{AgentKind, AgentOptions, Limit, Permissions, Quota, SlashCommand, ToolUse};
use anyhow::Result;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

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
    /// What a task's agent does without asking. The main agent only looks.
    pub permissions: Permissions,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub effort: Option<String>,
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
    /// What it thinks, piece by piece. Empty when it keeps that to itself.
    Thinking(String),
    Tool(ToolUse),
    Permission(PermissionRequest),
    /// All commands it has now.
    Commands(Vec<SlashCommand>),
    Usage {
        used: u64,
        size: u64,
    },
    /// All limits of its account, whenever they change.
    Limits(Vec<Limit>),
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
    /// Goes on with another model or effort. `None` leaves it as it is.
    fn choose(&self, model: Option<String>, effort: Option<String>);
    /// Asks how much of the account's limits is used, beside any turn. The
    /// sender is dropped when the agent is gone.
    fn ask_quota(&self, answer: oneshot::Sender<Result<Quota>>);
}

#[async_trait::async_trait]
pub trait Launcher: Send + Sync + 'static {
    /// Starts an agent. The process ends when the handle is dropped.
    async fn launch(
        &self,
        spec: LaunchSpec,
        events: UnboundedSender<AgentEvent>,
    ) -> Result<Arc<dyn AgentHandle>>;

    /// The models an agent offers, and the efforts of `model`, or of the one
    /// it uses by itself.
    async fn options(&self, kind: AgentKind, model: Option<String>) -> Result<AgentOptions>;

    /// The commands and skills an agent has in a folder.
    async fn commands(&self, kind: AgentKind, cwd: &Path) -> Result<Vec<SlashCommand>>;
}
