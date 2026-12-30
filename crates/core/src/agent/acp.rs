//! Agents reached over the Agent Client Protocol, version 1.

use super::{
    Access, AgentEvent, AgentHandle, LaunchSpec, Launcher, PermissionRequest, install, quota,
};
use crate::git;
use crate::mcp::SERVER_NAME;
use crate::model::{
    AgentKind, AgentOptions, Efforts, FileDiff, Offer, Permissions, Quota, SlashCommand, ToolState,
    ToolUse,
};
use crate::shell;
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    AvailableCommand, AvailableCommandInput, CancelNotification, ContentBlock, HttpHeader,
    InitializeRequest, LoadSessionRequest, McpServer, McpServerHttp, NewSessionRequest,
    NewSessionResponse, PermissionOptionKind, PromptRequest, QuotaStatusUpdateNotification,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    ResumeSessionRequest, SelectedPermissionOutcome, SessionConfigKind, SessionConfigOption,
    SessionConfigOptionCategory, SessionConfigSelectOptions, SessionNotification, SessionUpdate,
    SetSessionConfigOptionRequest, SetSessionModeRequest, StopReason, SystemPrompt, TextContent,
    ToolCallContent, ToolCallStatus, ToolCallUpdate, ToolKind,
};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, Client};
use anyhow::{Context as _, Result, anyhow, bail};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

/// The adapter itself is fetched before this clock starts.
const START_LIMIT: Duration = Duration::from_secs(90);
const COMMANDS_LIMIT: Duration = Duration::from_secs(45);

/// What comes after a change of model waits for it no longer than this.
const CHOOSE_LIMIT: Duration = Duration::from_secs(15);

pub struct AcpLauncher {
    home: PathBuf,
}

impl AcpLauncher {
    /// `home` is where the adapters are installed.
    pub fn new(home: PathBuf) -> Self {
        Self { home }
    }

    async fn config(&self, kind: AgentKind, env: Vec<(String, String)>) -> Result<AcpAgentConfig> {
        let adapter = install::adapter(kind, &self.home).await?;
        let config = AcpAgentConfig::new(adapter.program)
            .args(adapter.args)
            .env("PATH", shell::path())
            .envs(adapter.env)
            .envs(env);
        Ok(match kind {
            // Recent models keep their thoughts to themselves unless asked.
            AgentKind::Claude => config.env("CLAUDE_CODE_THINKING_DISPLAY", "summarized"),
            AgentKind::Codex => config.env("NO_BROWSER", "1"),
        })
    }
}

enum Command {
    Prompt(String),
    Choose {
        model: Option<String>,
        effort: Option<String>,
    },
    Quota(oneshot::Sender<Result<Quota>>),
    Cancel,
}

/// What was said about one tool use so far.
struct Known {
    tool: ToolUse,
    /// It is a call to the app's own MCP server.
    own: bool,
}

type Pending = Arc<
    Mutex<
        HashMap<
            String,
            (
                RequestPermissionRequest,
                Responder<RequestPermissionResponse>,
            ),
        >,
    >,
>;

struct Handle {
    session_id: String,
    resumed: bool,
    commands: UnboundedSender<Command>,
    pending: Pending,
}

impl AgentHandle for Handle {
    fn agent_session_id(&self) -> String {
        self.session_id.clone()
    }

    fn resumed(&self) -> bool {
        self.resumed
    }

    fn prompt(&self, text: String) {
        let _ = self.commands.send(Command::Prompt(text));
    }

    fn cancel(&self) {
        cancel_pending(&self.pending);
        let _ = self.commands.send(Command::Cancel);
    }

    fn answer(&self, request_id: &str, allow: bool) {
        let Some((request, responder)) = self.pending.lock().remove(request_id) else {
            return;
        };
        // "Allow for this task" is remembered by the engine, so the agent is
        // only ever told about this one use.
        let wanted: &[PermissionOptionKind] = if allow {
            &[
                PermissionOptionKind::AllowOnce,
                PermissionOptionKind::AllowAlways,
            ]
        } else {
            &[
                PermissionOptionKind::RejectOnce,
                PermissionOptionKind::RejectAlways,
            ]
        };
        let option = wanted
            .iter()
            .find_map(|kind| request.options.iter().find(|o| o.kind == *kind));
        let outcome = match option {
            Some(option) => RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                option.option_id.clone(),
            )),
            None => RequestPermissionOutcome::Cancelled,
        };
        let _ = responder.respond(RequestPermissionResponse::new(outcome));
    }

    fn choose(&self, model: Option<String>, effort: Option<String>) {
        let _ = self.commands.send(Command::Choose { model, effort });
    }

    fn ask_quota(&self, answer: oneshot::Sender<Result<Quota>>) {
        let _ = self.commands.send(Command::Quota(answer));
    }
}

fn cancel_pending(pending: &Pending) {
    for (_, (_, responder)) in pending.lock().drain() {
        let _ = responder.respond(RequestPermissionResponse::new(
            RequestPermissionOutcome::Cancelled,
        ));
    }
}

#[async_trait::async_trait]
impl Launcher for AcpLauncher {
    async fn launch(
        &self,
        spec: LaunchSpec,
        events: UnboundedSender<AgentEvent>,
    ) -> Result<Arc<dyn AgentHandle>> {
        let mut config = self.config(spec.kind, spec.env.clone()).await?;
        if spec.kind == AgentKind::Codex {
            config = config.env("INITIAL_AGENT_MODE", mode(&spec));
        }

        let pending: Pending = Arc::default();
        let (commands, inbox) = unbounded_channel();
        let (started, start) = oneshot::channel();
        let connection = tokio::spawn(run(config, spec, events, inbox, pending.clone(), started));

        let started = tokio::time::timeout(START_LIMIT, start).await;
        if started.is_err() {
            // Takes the process down with it.
            connection.abort();
        }
        let (session_id, resumed) = started
            .context("the agent did not start in time")?
            .context("the agent stopped while starting")??;
        Ok(Arc::new(Handle {
            session_id,
            resumed,
            commands,
            pending,
        }))
    }

    async fn options(&self, kind: AgentKind, model: Option<String>) -> Result<AgentOptions> {
        let config = self.config(kind, vec![]).await?;
        let cwd = self.home.clone();
        let asked = Client.v1().name("saihai").connect_with(
            AcpAgent::new(config),
            async move |cx: ConnectionTo<Agent>| Ok(ask_options(&cx, cwd, model).await),
        );
        tokio::time::timeout(START_LIMIT, asked)
            .await
            .context("the agent did not answer in time")?
            .map_err(|e| anyhow!("the agent did not say which models it has: {e}"))?
    }

    async fn commands(&self, kind: AgentKind, cwd: &Path) -> Result<Vec<SlashCommand>> {
        let config = self.config(kind, vec![]).await?;
        let (sender, mut said) = unbounded_channel();
        let cwd = cwd.to_path_buf();
        let asked = Client
            .v1()
            .name("saihai")
            .on_receive_notification(
                async move |notice: SessionNotification, _cx| {
                    if let SessionUpdate::AvailableCommandsUpdate(update) = notice.update {
                        let _ = sender.send(commands_of(kind, update.available_commands));
                    }
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .connect_with(
                AcpAgent::new(config),
                async move |cx: ConnectionTo<Agent>| {
                    let session = open_to_look(&cx, cwd).await;
                    Ok(match session {
                        // Said right after the conversation was opened.
                        Ok(_) => said.recv().await.context("the agent named no commands"),
                        Err(error) => Err(error),
                    })
                },
            );
        tokio::time::timeout(COMMANDS_LIMIT, asked)
            .await
            .context("the agent did not answer in time")?
            .map_err(|e| anyhow!("the agent did not say which commands it has: {e}"))?
    }
}

/// The commands of Claude Code itself. All others it names are skills.
const CLAUDE_COMMANDS: &[&str] = &[
    "advisor",
    "autocompact",
    "code-review",
    "compact",
    "config",
    "context",
    "debug",
    "goal",
    "import",
    "init",
    "insights",
    "list-agents",
    "loop",
    "mcp",
    "output-style",
    "plugin",
    "recap",
    "reload-skills",
    "remote-control",
    "schedule",
    "security-review",
    "skill-doctor",
    "team-onboarding",
    "ultrareview",
    "usage",
    "usage-credits",
];

/// Not offered: the app has its own way for these, or, like signing out, they
/// reach further than this conversation.
const LEFT_OUT: &[&str] = &["model", "effort", "plan", "rename", "logout"];

/// The agent's own commands first, then skills, each in the agent's order.
fn commands_of(kind: AgentKind, available: Vec<AvailableCommand>) -> Vec<SlashCommand> {
    let mut commands: Vec<SlashCommand> = available
        .into_iter()
        .filter(|command| !LEFT_OUT.contains(&command.name.as_str()))
        .map(|command| {
            let skill = match kind {
                AgentKind::Claude => !CLAUDE_COMMANDS.contains(&command.name.as_str()),
                AgentKind::Codex => command.name.starts_with('$'),
            };
            let name = match command.name.starts_with('$') {
                true => command.name,
                false => format!("/{}", command.name),
            };
            let hint = match command.input {
                Some(AvailableCommandInput::Unstructured(input)) => input.hint,
                _ => String::new(),
            };
            let words: Vec<&str> = command.description.split_whitespace().collect();
            SlashCommand {
                name,
                description: clip(&words.join(" "), 240).replace('\n', ""),
                hint,
                skill,
            }
        })
        .collect();
    commands.sort_by_key(|command| command.skill);
    commands
}

/// Opens a conversation that nobody will continue, to see what it offers.
async fn ask_options(
    cx: &ConnectionTo<Agent>,
    cwd: PathBuf,
    model: Option<String>,
) -> Result<AgentOptions> {
    let session = open_to_look(cx, cwd).await?;
    let mut options = session.config_options.unwrap_or_default();
    let (models, usual) = offers(&options, &SessionConfigOptionCategory::Model);
    if model.is_some() {
        let id = session.session_id.to_string();
        choose(cx, &id, &mut options, model.clone(), None).await;
    }
    let asked = model.unwrap_or_else(|| usual.clone());
    let (offers, effort) = offers(&options, &SessionConfigOptionCategory::ThoughtLevel);
    let efforts = Efforts {
        offers,
        usual: effort,
    };
    Ok(AgentOptions {
        models,
        usual,
        efforts: HashMap::from([(asked, efforts)]),
    })
}

async fn open_to_look(cx: &ConnectionTo<Agent>, cwd: PathBuf) -> Result<NewSessionResponse> {
    cx.send_request(InitializeRequest::new(ProtocolVersion::V1))
        .block_task()
        .await
        .map_err(|e| anyhow!("the agent did not answer: {e}"))?;
    cx.send_request(NewSessionRequest::new(cwd))
        .block_task()
        .await
        .map_err(|e| anyhow!("the agent could not start a session: {e}"))
}

/// The values of one option, and the one in use.
fn offers(
    options: &[SessionConfigOption],
    category: &SessionConfigOptionCategory,
) -> (Vec<Offer>, String) {
    let option = options
        .iter()
        .find(|o| o.category.as_ref() == Some(category));
    let Some(SessionConfigKind::Select(select)) = option.map(|o| &o.kind) else {
        return Default::default();
    };
    let values = match &select.options {
        SessionConfigSelectOptions::Ungrouped(values) => values.iter().collect(),
        SessionConfigSelectOptions::Grouped(groups) => {
            groups.iter().flat_map(|group| &group.options).collect()
        }
        _ => vec![],
    };
    let offers = values
        .into_iter()
        // Codex hands work out by itself at this level. Only the app does that.
        .filter(|value| value.value.to_string() != "ultra")
        .map(|value| Offer {
            value: value.value.to_string(),
            name: value.name.clone(),
            description: value.description.clone().unwrap_or_default(),
        })
        .collect();
    (offers, select.current_value.to_string())
}

/// Sets the model first: the efforts on offer depend on it.
async fn choose(
    cx: &ConnectionTo<Agent>,
    session_id: &str,
    options: &mut Vec<SessionConfigOption>,
    model: Option<String>,
    effort: Option<String>,
) {
    for (category, wanted) in [
        (SessionConfigOptionCategory::Model, model),
        (SessionConfigOptionCategory::ThoughtLevel, effort),
    ] {
        let Some(wanted) = wanted else { continue };
        let Some(option) = options
            .iter()
            .find(|o| o.category.as_ref() == Some(&category))
        else {
            continue;
        };
        let request = SetSessionConfigOptionRequest::new(
            session_id.to_string(),
            option.id.clone(),
            wanted.as_str(),
        );
        let answer = cx.send_request(request).block_task();
        match tokio::time::timeout(CHOOSE_LIMIT, answer).await {
            Ok(Ok(answer)) => *options = answer.config_options,
            Ok(Err(error)) => tracing::warn!(%error, wanted, "the agent keeps what it had"),
            Err(_) => tracing::warn!(wanted, "the agent did not confirm a choice in time"),
        }
    }
}

/// Owns the connection from start to exit.
async fn run(
    config: AcpAgentConfig,
    spec: LaunchSpec,
    events: UnboundedSender<AgentEvent>,
    inbox: UnboundedReceiver<Command>,
    pending: Pending,
    started: oneshot::Sender<Result<(String, bool)>>,
) {
    let started = Arc::new(Mutex::new(Some(started)));
    // Replaying an old conversation must not write it into the log again.
    let listening = Arc::new(AtomicBool::new(false));
    let tools: Arc<Mutex<HashMap<String, Known>>> = Arc::default();
    let cwd = spec.cwd.clone();

    let outcome = Client
        .v1()
        .name("saihai")
        .on_receive_notification(
            {
                let (events, listening, tools, cwd) = (
                    events.clone(),
                    listening.clone(),
                    tools.clone(),
                    cwd.clone(),
                );
                let kind = spec.kind;
                async move |notice: SessionNotification, _cx| {
                    // Said while the conversation is still being opened.
                    if let SessionUpdate::AvailableCommandsUpdate(update) = notice.update {
                        let commands = commands_of(kind, update.available_commands);
                        let _ = events.send(AgentEvent::Commands(commands));
                    } else if listening.load(Ordering::Relaxed)
                        && let Some(event) = translate(notice.update, &tools, &cwd)
                    {
                        let _ = events.send(event);
                    }
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_notification(
            {
                let events = events.clone();
                async move |notice: QuotaStatusUpdateNotification, _cx| {
                    let _ = events.send(AgentEvent::Limits(quota::limits(notice.pools)));
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            {
                let (events, pending, tools, cwd) =
                    (events.clone(), pending.clone(), tools.clone(), cwd.clone());
                async move |request: RequestPermissionRequest, responder, _cx| {
                    let id = uuid::Uuid::new_v4().to_string();
                    let event = permission(&id, &request, &tools, &cwd);
                    // Stored first: the engine may answer before this returns.
                    pending.lock().insert(id, (request, responder));
                    let _ = events.send(AgentEvent::Permission(event));
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(AcpAgent::new(config), {
            let (started, events) = (started.clone(), events.clone());
            async move |cx: ConnectionTo<Agent>| {
                let session = match open(&cx, &spec).await {
                    Ok(session) => session,
                    Err(error) => {
                        if let Some(started) = started.lock().take() {
                            let _ = started.send(Err(error));
                        }
                        return Ok(());
                    }
                };
                listening.store(true, Ordering::Relaxed);
                if let Some(started) = started.lock().take() {
                    let _ = started.send(Ok((session.session_id.clone(), session.resumed)));
                }
                converse(cx, session, inbox, events).await;
                Ok(())
            }
        })
        .await;

    cancel_pending(&pending);
    let reason = match outcome {
        Ok(()) => "the agent was stopped".to_string(),
        Err(error) => error.to_string(),
    };
    if let Some(started) = started.lock().take() {
        let _ = started.send(Err(anyhow!("{reason}")));
    }
    let _ = events.send(AgentEvent::Exited(reason));
}

/// Relays prompts until the handle is dropped.
async fn converse(
    cx: ConnectionTo<Agent>,
    session: Opened,
    mut inbox: UnboundedReceiver<Command>,
    events: UnboundedSender<AgentEvent>,
) {
    let Opened {
        session_id,
        mut preface,
        mut options,
        reports,
        ..
    } = session;
    while let Some(command) = inbox.recv().await {
        match command {
            Command::Prompt(text) => {
                let text = match preface.take() {
                    Some(preface) => format!("{preface}\n\n---\n\n{text}"),
                    None => text,
                };
                let request = PromptRequest::new(
                    session_id.clone(),
                    vec![ContentBlock::Text(TextContent::new(text))],
                );
                let events = events.clone();
                // Sent here, so that a cancellation cannot overtake it.
                let answer = cx.send_request(request).block_task();
                tokio::spawn(async move {
                    let event = match answer.await {
                        Ok(response) => match response.stop_reason {
                            StopReason::Cancelled => AgentEvent::TurnEnded { cancelled: true },
                            StopReason::Refusal => {
                                AgentEvent::TurnFailed("the agent declined to continue".into())
                            }
                            StopReason::MaxTokens => {
                                AgentEvent::TurnFailed("the agent ran out of tokens".into())
                            }
                            _ => AgentEvent::TurnEnded { cancelled: false },
                        },
                        Err(error) => AgentEvent::TurnFailed(error.to_string()),
                    };
                    let _ = events.send(event);
                });
            }
            Command::Choose { model, effort } => {
                choose(&cx, &session_id, &mut options, model, effort).await;
            }
            Command::Quota(answer) => {
                let cx = cx.clone();
                tokio::spawn(async move {
                    let _ = answer.send(quota::ask(&cx, reports).await);
                });
            }
            Command::Cancel => {
                let _ = cx.send_notification(CancelNotification::new(session_id.clone()));
            }
        }
    }
}

fn mode(spec: &LaunchSpec) -> &'static str {
    use Permissions::{Ask, Auto, Bypass};
    match (spec.kind, spec.access, spec.permissions) {
        (_, Access::Look, _) | (_, _, Ask) => careful_mode(spec),
        // The tools that change files are taken away in "meta".
        (AgentKind::Claude, _, Auto) => "auto",
        (AgentKind::Claude, _, Bypass) => "bypassPermissions",
        // Any freer mode of Codex would let research change files.
        (AgentKind::Codex, Access::Research, _) => careful_mode(spec),
        (AgentKind::Codex, Access::Write, Auto) => "agent",
        (AgentKind::Codex, Access::Write, Bypass) => "agent-full-access",
    }
}

/// The mode in which a person is asked, which every agent has.
fn careful_mode(spec: &LaunchSpec) -> &'static str {
    match (spec.kind, spec.access) {
        // In "default" Claude Code asks before doing anything but reading.
        (AgentKind::Claude, Access::Write) => "acceptEdits",
        (AgentKind::Claude, _) => "default",
        (AgentKind::Codex, Access::Write) => "workspace-write",
        (AgentKind::Codex, _) => "read-only",
    }
}

fn meta(spec: &LaunchSpec) -> serde_json::Map<String, Value> {
    if spec.kind != AgentKind::Claude {
        return serde_json::Map::new();
    }
    // Agents never start agents of their own: the app is the only place where
    // work is handed out. Questions go through the app's own tool.
    let mut disallowed = vec![
        "Agent",
        "Task",
        "Workflow",
        "AskUserQuestion",
        "EnterPlanMode",
        "ExitPlanMode",
        "EnterWorktree",
        "ExitWorktree",
        "CronCreate",
        "ScheduleWakeup",
    ];
    if spec.access != Access::Write {
        disallowed.extend(["Edit", "MultiEdit", "Write", "NotebookEdit"]);
    }
    if spec.access == Access::Look {
        disallowed.push("Bash");
    }
    let options = json!({
        "disallowedTools": disallowed,
        "allowedTools": [format!("mcp__{SERVER_NAME}")],
        "allowDangerouslySkipPermissions": mode(spec) == "bypassPermissions",
    });
    let Value::Object(map) = json!({ "claudeCode": { "options": options } }) else {
        unreachable!("an object literal is an object");
    };
    map
}

struct Opened {
    session_id: String,
    resumed: bool,
    /// To be put in front of the first prompt.
    preface: Option<String>,
    options: Vec<SessionConfigOption>,
    reports: quota::Reports,
}

async fn open(cx: &ConnectionTo<Agent>, spec: &LaunchSpec) -> Result<Opened> {
    let hello = cx
        .send_request(InitializeRequest::new(ProtocolVersion::V1))
        .block_task()
        .await
        .map_err(|e| anyhow!("the agent did not answer: {e}"))?;
    let abilities = hello.agent_capabilities;
    let reports = quota::Reports::of(&abilities);

    let server = McpServer::Http(McpServerHttp::new(SERVER_NAME, &spec.mcp_url).headers(vec![
        HttpHeader::new("Authorization", format!("Bearer {}", spec.mcp_token)),
    ]));
    let servers = vec![server];
    let takes_instructions = abilities.session_capabilities.system_prompt.is_some();
    let instructions = takes_instructions.then(|| {
        SystemPrompt::new(vec![ContentBlock::Text(TextContent::new(
            spec.instructions.clone(),
        ))])
    });

    let mut opened = None;
    if let Some(id) = &spec.resume {
        let result = if abilities.session_capabilities.resume.is_some() {
            let request = ResumeSessionRequest::new(id.clone(), &spec.cwd)
                .mcp_servers(servers.clone())
                .system_prompt(instructions.clone())
                .meta(meta(spec));
            cx.send_request(request)
                .block_task()
                .await
                .map(|r| r.config_options)
        } else {
            let request = LoadSessionRequest::new(id.clone(), &spec.cwd)
                .mcp_servers(servers.clone())
                .system_prompt(instructions.clone())
                .meta(meta(spec));
            cx.send_request(request)
                .block_task()
                .await
                .map(|r| r.config_options)
        };
        match result {
            Ok(options) => opened = Some((id.clone(), true, options)),
            Err(error) => tracing::warn!(%error, "starting a new conversation instead of resuming"),
        }
    }
    let (session_id, resumed, options) = match opened {
        Some(opened) => opened,
        None => {
            let request = NewSessionRequest::new(&spec.cwd)
                .mcp_servers(servers)
                .system_prompt(instructions)
                .meta(meta(spec));
            let session = cx
                .send_request(request)
                .block_task()
                .await
                .map_err(|e| anyhow!("{} could not start a session: {e}", spec.kind.label()))?;
            (
                session.session_id.to_string(),
                false,
                session.config_options,
            )
        }
    };

    // Never left at whatever the person's own default is: that may be a mode
    // that approves everything.
    let set = |mode: &'static str| {
        cx.send_request(SetSessionModeRequest::new(session_id.clone(), mode))
            .block_task()
    };
    let (wanted, careful) = (mode(spec), careful_mode(spec));
    if let Err(error) = set(wanted).await {
        // The account, its settings or the model may not have the freer modes.
        if wanted == careful {
            bail!("could not set the agent's permissions: {error}");
        }
        tracing::warn!(%error, wanted, "asking a person for permissions instead");
        set(careful)
            .await
            .map_err(|e| anyhow!("could not set the agent's permissions: {e}"))?;
    }

    let mut options = options.unwrap_or_default();
    choose(
        cx,
        &session_id,
        &mut options,
        spec.model.clone(),
        spec.effort.clone(),
    )
    .await;
    // An agent without a system prompt reads them with its first message.
    let preface = (!takes_instructions && !resumed).then(|| spec.instructions.clone());
    Ok(Opened {
        session_id,
        resumed,
        preface,
        options,
        reports,
    })
}

fn kind_name(kind: &ToolKind) -> &'static str {
    match kind {
        ToolKind::Read => "read",
        ToolKind::Edit => "edit",
        ToolKind::Delete => "delete",
        ToolKind::Move => "move",
        ToolKind::Search => "search",
        ToolKind::Execute => "execute",
        ToolKind::Think => "think",
        ToolKind::Fetch => "fetch",
        _ => "other",
    }
}

fn translate(
    update: SessionUpdate,
    tools: &Mutex<HashMap<String, Known>>,
    cwd: &std::path::Path,
) -> Option<AgentEvent> {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) => match chunk.content {
            ContentBlock::Text(text) => Some(AgentEvent::Text(text.text)),
            _ => None,
        },
        SessionUpdate::AgentThoughtChunk(chunk) => {
            Some(AgentEvent::Thinking(match chunk.content {
                ContentBlock::Text(text) => text.text,
                _ => String::new(),
            }))
        }
        SessionUpdate::ToolCall(call) => {
            let mut tools = tools.lock();
            let tool = merge(&mut tools, ToolCallUpdate::from(call), cwd);
            Some(AgentEvent::Tool(tool))
        }
        SessionUpdate::ToolCallUpdate(update) => {
            let mut tools = tools.lock();
            let before = tools
                .get(&update.tool_call_id.to_string())
                .map(|known| known.tool.clone());
            let tool = merge(&mut tools, update, cwd);
            (before.as_ref() != Some(&tool)).then_some(AgentEvent::Tool(tool))
        }
        SessionUpdate::UsageUpdate(usage) => Some(AgentEvent::Usage {
            used: usage.used,
            size: usage.size,
        }),
        _ => None,
    }
}

/// Folds an update into what is known about the tool use.
fn merge(
    tools: &mut HashMap<String, Known>,
    update: ToolCallUpdate,
    cwd: &std::path::Path,
) -> ToolUse {
    let id = update.tool_call_id.to_string();
    let known = tools.entry(id.clone()).or_insert_with(|| Known {
        own: false,
        tool: ToolUse {
            id,
            title: String::new(),
            kind: "other".into(),
            state: ToolState::Running,
            detail: String::new(),
            diffs: vec![],
        },
    });
    let fields = update.fields;
    known.own |= is_own_call(fields.name.as_deref(), fields.raw_input.as_ref());
    let tool = &mut known.tool;
    if let Some(title) = fields.title {
        let prefix = format!("{}/", cwd.display());
        let title = title.trim_matches('`').replace(&prefix, "");
        tool.title = unwrap_shell(&title).unwrap_or(title);
    }
    if let Some(kind) = fields.kind {
        tool.kind = kind_name(&kind).into();
    }
    if let Some(status) = fields.status {
        tool.state = match status {
            ToolCallStatus::Completed => ToolState::Done,
            ToolCallStatus::Failed => ToolState::Failed,
            _ => ToolState::Running,
        };
    }
    if let Some(command) = fields.raw_input.as_ref().and_then(command_of) {
        tool.title = command;
    }
    if let Some(content) = fields.content {
        let mut text = String::new();
        let mut diffs = Vec::new();
        for part in content {
            match part {
                ToolCallContent::Content(content) => {
                    if let ContentBlock::Text(t) = content.content {
                        text.push_str(&t.text);
                    }
                }
                ToolCallContent::Diff(diff) => {
                    let path = diff.path.strip_prefix(cwd).unwrap_or(&diff.path);
                    diffs.push(FileDiff::between(
                        &path.to_string_lossy(),
                        diff.old_text.as_deref().unwrap_or(""),
                        &diff.new_text,
                    ));
                }
                _ => {}
            }
        }
        if !text.is_empty() {
            tool.detail = clip(&text, 6000);
        }
        if !diffs.is_empty() {
            tool.diffs = diffs;
        }
    }
    tool.clone()
}

/// The command line in a tool's input, in either agent's form.
fn command_of(input: &Value) -> Option<String> {
    match &input["command"] {
        Value::String(command) => Some(unwrap_shell(command).unwrap_or_else(|| command.clone())),
        Value::Array(words) => {
            let words: Vec<&str> = words.iter().filter_map(Value::as_str).collect();
            match words.as_slice() {
                [shell, flag, script] if is_shell(shell) && is_script_flag(flag) => {
                    Some(script.to_string())
                }
                [] => None,
                words => Some(words.join(" ")),
            }
        }
        _ => None,
    }
}

fn is_shell(program: &str) -> bool {
    let name = program.rsplit('/').next().unwrap_or(program);
    matches!(name, "sh" | "bash" | "zsh")
}

fn is_script_flag(flag: &str) -> bool {
    matches!(flag, "-c" | "-lc")
}

/// The script in `/bin/zsh -lc '...'`, the way Codex writes every command.
/// `None` when it cannot be told apart for certain.
fn unwrap_shell(command: &str) -> Option<String> {
    let (shell, rest) = command.split_once(' ')?;
    let (flag, script) = rest.split_once(' ')?;
    if !is_shell(shell) || !is_script_flag(flag) {
        return None;
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:=,@%+".contains(c);
    for quote in ['\'', '"'] {
        if let Some(inner) = script
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            let certain = !inner.contains([quote, '\\']) && (quote == '\'' || !inner.contains('$'));
            return certain.then(|| inner.to_string());
        }
    }
    script.chars().all(plain).then(|| script.to_string())
}

fn permission(
    id: &str,
    request: &RequestPermissionRequest,
    tools: &Mutex<HashMap<String, Known>>,
    cwd: &std::path::Path,
) -> PermissionRequest {
    let call = &request.tool_call;
    let raw = call.fields.raw_input.clone().unwrap_or(Value::Null);
    let mut tools = tools.lock();
    let mut tool = merge(&mut tools, call.clone(), cwd);
    // Codex names the server when the call starts, or in the request itself
    // when it has several calls waiting.
    let own_tool = tools.get(&tool.id).is_some_and(|known| known.own)
        || (raw["serverName"] == SERVER_NAME && has_mark(request, "is_mcp_tool_approval"));
    let paths: Vec<String> = call
        .fields
        .locations
        .iter()
        .flatten()
        .map(|l| {
            l.path
                .strip_prefix(cwd)
                .unwrap_or(&l.path)
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    let command = command_of(&raw);
    let subject = command
        .clone()
        .or_else(|| (tool.kind != "execute" && !paths.is_empty()).then(|| paths.join(", ")))
        .unwrap_or_else(|| tool.title.clone());
    let mut detail = ["description", "reason", "justification"]
        .iter()
        .find_map(|key| raw[key].as_str())
        .unwrap_or_default()
        .to_string();
    if command.is_some() && !(raw["url"].is_null() && raw["additionalPermissions"].is_null()) {
        // It asks to reach further than the command alone would, which having
        // allowed the command does not cover.
        tool.kind = "other".into();
        if detail.is_empty() {
            detail = tool.detail.clone();
        }
    }
    PermissionRequest {
        id: id.into(),
        title: tool.title,
        kind: tool.kind,
        subject,
        detail,
        own_tool,
    }
}

fn has_mark(request: &RequestPermissionRequest, name: &str) -> bool {
    request
        .meta
        .as_ref()
        .is_some_and(|meta| meta.get(name) == Some(&Value::Bool(true)))
}

/// `mcp__saihai__report` as Claude Code's tool name, or the server and tool
/// in the input of Codex's MCP calls. A title proves nothing: it can hold the
/// name of a file.
fn is_own_call(name: Option<&str>, input: Option<&Value>) -> bool {
    let named = name
        .and_then(|name| name.strip_prefix("mcp__"))
        .and_then(|rest| rest.strip_prefix(SERVER_NAME))
        .is_some_and(|rest| rest.starts_with("__"));
    named
        || input.is_some_and(|input| {
            input["server"] == SERVER_NAME
                && input["tool"].is_string()
                && input["command"].is_null()
        })
}

pub(crate) fn clip(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n…", &text[..end])
}

impl FileDiff {
    /// A diff between two versions of a file's text, or of a part of it.
    pub fn between(path: &str, old: &str, new: &str) -> Self {
        let diff = similar::TextDiff::from_lines(old, new);
        let patch = diff.unified_diff().context_radius(3).to_string();
        let whole = format!("diff --git a/{path} b/{path}\n{patch}");
        git::parse_diff(&whole).pop().unwrap_or(FileDiff {
            path: path.into(),
            additions: 0,
            deletions: 0,
            patch: String::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_come_before_skills() {
        let command = |name: &str| AvailableCommand::new(name, "Two\nlines");
        let names = |kind, names: &[&str]| {
            let commands = commands_of(kind, names.iter().map(|name| command(name)).collect());
            let named = commands.into_iter().map(|c| (c.name, c.skill));
            named.collect::<Vec<_>>()
        };
        assert_eq!(
            names(AgentKind::Claude, &["pdf", "compact", "model"]),
            [("/compact".to_string(), false), ("/pdf".to_string(), true)]
        );
        // Signing out reaches further than one conversation.
        assert_eq!(
            names(AgentKind::Codex, &["$pdf", "logout", "compact"]),
            [("/compact".to_string(), false), ("$pdf".to_string(), true)]
        );
        let described = commands_of(AgentKind::Claude, vec![command("pdf")]);
        assert_eq!(described[0].description, "Two lines");
    }

    #[test]
    fn agents_are_as_free_as_their_channel_says() {
        use Access::*;
        use AgentKind::*;
        use Permissions::*;
        for (kind, access, permissions, expected) in [
            (Claude, Write, Auto, "auto"),
            (Claude, Write, Bypass, "bypassPermissions"),
            (Claude, Write, Ask, "acceptEdits"),
            (Claude, Research, Auto, "auto"),
            (Claude, Research, Bypass, "bypassPermissions"),
            (Claude, Research, Ask, "default"),
            (Codex, Write, Auto, "agent"),
            (Codex, Write, Bypass, "agent-full-access"),
            (Codex, Write, Ask, "workspace-write"),
            // Research must not change files, and the main agent only looks.
            (Codex, Research, Bypass, "read-only"),
            (Claude, Look, Bypass, "default"),
            (Codex, Look, Bypass, "read-only"),
        ] {
            let spec = LaunchSpec {
                kind,
                access,
                permissions,
                cwd: PathBuf::new(),
                model: None,
                effort: None,
                instructions: String::new(),
                resume: None,
                mcp_url: String::new(),
                mcp_token: String::new(),
                env: vec![],
            };
            assert_eq!(mode(&spec), expected, "{kind:?} {access:?} {permissions:?}");
            if kind == Claude {
                let meta = Value::Object(meta(&spec));
                let skips = &meta["claudeCode"]["options"]["allowDangerouslySkipPermissions"];
                assert_eq!(skips, &json!(expected == "bypassPermissions"));
            }
        }
    }

    #[test]
    fn unwraps_shell_commands() {
        assert_eq!(
            command_of(&json!({ "command": "cargo test" })).unwrap(),
            "cargo test"
        );
        assert_eq!(
            command_of(&json!({ "command": ["/bin/zsh", "-lc", "cargo add x"] })).unwrap(),
            "cargo add x"
        );
        assert_eq!(
            command_of(&json!({ "command": ["ls", "-a"] })).unwrap(),
            "ls -a"
        );
        assert_eq!(command_of(&json!({ "path": "x" })), None);
    }

    #[test]
    fn shows_the_command_and_not_the_shell_around_it() {
        let of = |command: &str| command_of(&json!({ "command": command })).unwrap();
        assert_eq!(of("/bin/zsh -lc 'cargo add x'"), "cargo add x");
        assert_eq!(of("bash -lc ls"), "ls");
        // Anything uncertain is shown, and remembered, as it stands.
        for whole in [
            r"/bin/zsh -lc 'a '\''b'",
            "/bin/zsh -lc 'a' 'b'",
            "/bin/zsh -lc \"echo $HOME\"",
            "/bin/zsh -lc a b",
        ] {
            assert_eq!(of(whole), whole);
        }
        let words = json!({ "command": ["grep", "-c", "x"] });
        assert_eq!(command_of(&words).unwrap(), "grep -c x");
    }

    fn asked(raw: Value) -> RequestPermissionRequest {
        serde_json::from_value(raw).unwrap()
    }

    #[test]
    fn recognises_only_its_own_tools() {
        assert!(is_own_call(Some("mcp__saihai__spawn_task"), None));
        assert!(!is_own_call(Some("mcp__saihai2__x"), None));
        assert!(!is_own_call(Some("mcp__other__saihai__x"), None));
        assert!(!is_own_call(Some("saihai"), None));

        // As Codex's adapter does it: the call first, then a bare request.
        let tools = Mutex::default();
        let cwd = std::path::Path::new("/w");
        let start = |id: &str, server: &str| {
            let update = json!({
                "sessionUpdate": "tool_call", "toolCallId": id, "title": format!("{server}: report"),
                "kind": "execute", "status": "in_progress",
                "rawInput": { "server": server, "tool": "report", "arguments": {} },
            });
            translate(serde_json::from_value(update).unwrap(), &tools, cwd);
        };
        start("a", "saihai");
        start("b", "other");
        let ask = |call: Value| {
            let request = asked(json!({
                "sessionId": "s", "toolCall": call, "options": [],
                "_meta": { "is_mcp_tool_approval": true },
            }));
            permission("1", &request, &tools, cwd).own_tool
        };
        let bare = |id: &str| json!({ "toolCallId": id, "kind": "execute", "status": "pending" });
        assert!(ask(bare("a")));
        assert!(!ask(bare("b")));
        let several = |server: &str| json!({ "toolCallId": "c", "kind": "execute", "rawInput": { "serverName": server } });
        assert!(ask(several("saihai")));
        assert!(!ask(several("other")));

        // A file with a fitting name is still a file.
        let request = asked(json!({
            "sessionId": "s", "options": [],
            "toolCall": { "toolCallId": "d", "title": "mcp__saihai__x", "kind": "edit" },
        }));
        assert!(!permission("1", &request, &tools, cwd).own_tool);
    }

    #[test]
    fn a_request_for_the_network_is_not_just_its_command() {
        let request = asked(json!({
            "sessionId": "s", "options": [],
            "toolCall": {
                "toolCallId": "a", "title": "https network access to x.dev", "kind": "execute",
                "rawInput": { "command": "/bin/zsh -lc 'npm test'", "url": "https://x.dev" },
                "content": [{ "type": "content", "content": { "type": "text", "text": "https access to x.dev" } }],
            },
        }));
        let asked = permission("1", &request, &Mutex::default(), std::path::Path::new("/w"));
        assert_eq!(
            (asked.kind.as_str(), asked.subject.as_str()),
            ("other", "npm test")
        );
        assert_eq!(asked.detail, "https access to x.dev");
    }

    #[test]
    fn counts_changed_lines() {
        let diff = FileDiff::between("a.rs", "one\ntwo\n", "one\n2\nthree\n");
        assert_eq!((diff.additions, diff.deletions), (2, 1));
        assert!(diff.patch.starts_with("@@"));
    }
}
