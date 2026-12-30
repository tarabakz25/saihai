//! One worker per session: it owns the agent's process, feeds it one prompt
//! at a time and writes what comes back into the log.

use super::Engine;
use crate::agent::{Access, AgentEvent, AgentHandle, LaunchSpec, PermissionRequest};
use crate::mcp::Role;
use crate::model::*;
use crate::prompts;
use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::time::Instant;

/// An agent with nothing to do is ended after this long. Its conversation is
/// resumed when there is something to do again.
const IDLE_LIMIT: Duration = Duration::from_secs(10 * 60);

/// How long an agent gets to end a turn it was told to end.
const CANCEL_LIMIT: Duration = Duration::from_secs(15);

/// Something for an agent to read. Kept in the store until its turn is over,
/// so that a restart loses nothing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Message {
    pub text: String,
    /// Ends the current turn and goes ahead of everything that waits.
    #[serde(default)]
    pub interrupt: bool,
    /// Says everything a new conversation needs to know.
    #[serde(default)]
    pub opening: bool,
    /// Starts with the name of a command, and must reach the agent that way.
    #[serde(default)]
    pub command: bool,
    /// Which of the instructions given to a task this is, since the app
    /// started. 0 for anything else.
    #[serde(skip)]
    pub number: u64,
}

impl Message {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
}

/// What a session's agent was yet to finish when the app ended.
#[derive(Default, Serialize, Deserialize)]
pub(super) struct Unfinished {
    /// The first message had reached the agent.
    pub begun: bool,
    pub messages: Vec<Message>,
}

pub(super) enum Order {
    Prompt(Message),
    Answer {
        request_id: String,
        allow: bool,
    },
    /// Go on with another model or effort.
    Choose {
        model: Option<String>,
        effort: Option<String>,
    },
    /// End the current turn and forget what was queued.
    Stop,
    /// End the process as well, for good.
    Close,
}

/// How a turn ended, once nothing else is queued.
pub(super) enum Outcome {
    Ended,
    Stopped,
    Failed(String),
}

struct Running {
    handle: Arc<dyn AgentHandle>,
    events: UnboundedReceiver<AgentEvent>,
}

struct Worker {
    engine: Arc<Engine>,
    session_id: String,
    orders: UnboundedReceiver<Order>,
    running: Option<Running>,
    queue: VecDeque<Message>,
    /// The message whose turn it is.
    current: Option<Message>,
    /// It has reached the agent.
    begun: bool,
    stopping: bool,
    closing: bool,
    /// When to give up on an agent that does not end its turn.
    cancel_by: Option<Instant>,
    /// When it was given what it works on now.
    began: Millis,
    /// Not in the log yet. At most one of the two holds something.
    thought: String,
    text: String,
    /// The agent has said something in this turn.
    said: bool,
}

fn unfinished_key(session_id: &str) -> String {
    format!("unfinished:{session_id}")
}

impl Engine {
    pub(super) fn order(&self, session_id: &str, order: Order) {
        let mut workers = self.workers.lock();
        let prompts = matches!(order, Order::Prompt(_));
        if prompts {
            // Before the worker gets to it, so that nobody takes the session
            // for idle in between.
            self.update_live(session_id, |live| live.busy = true);
        }
        let order = match workers.get(session_id) {
            Some(worker) => match worker.send(order) {
                Ok(()) => return,
                Err(unsent) => unsent.0,
            },
            None => order,
        };
        // Only a message is worth starting an agent for.
        if !prompts {
            return;
        }
        let (sender, orders) = unbounded_channel();
        let _ = sender.send(order);
        workers.insert(session_id.to_string(), sender);
        let worker = Worker {
            engine: self.arc(),
            session_id: session_id.to_string(),
            orders,
            running: None,
            queue: VecDeque::new(),
            current: None,
            begun: false,
            stopping: false,
            closing: false,
            cancel_by: None,
            began: 0,
            thought: String::new(),
            text: String::new(),
            said: false,
        };
        self.runtime.spawn(worker.work());
    }

    pub(super) fn close(&self, session_id: &str) {
        if let Some(worker) = self.workers.lock().remove(session_id) {
            let _ = worker.send(Order::Close);
        }
    }

    pub(super) fn unfinished(&self, session_id: &str) -> Unfinished {
        self.setting(&unfinished_key(session_id))
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    }

    /// Everything needed to start, or resume, a session's agent.
    fn launch_spec(&self, session: &Session) -> Result<LaunchSpec> {
        let channel = self.store.channel(&session.channel_id)?;
        let mcp = self.mcp.get().context("the engine has not started")?;
        let (role, access, cwd, (model, effort), instructions, env) = match &session.task_id {
            None => (
                Role::Main,
                Access::Look,
                channel.repo_path.clone(),
                (channel.main_model.clone(), channel.main_effort.clone()),
                prompts::main_instructions(&channel),
                vec![],
            ),
            Some(id) => {
                let task = self.store.task(id)?;
                let model = (task.agent == channel.task_agent)
                    .then(|| channel.task_model.clone())
                    .flatten();
                (
                    Role::Task,
                    if task.read_only {
                        Access::Research
                    } else {
                        Access::Write
                    },
                    task.worktree.clone().context("the task has no worktree")?,
                    (model, None),
                    prompts::task_instructions(&channel, &task),
                    task.port
                        .map(|port| ("PORT".to_string(), port.to_string()))
                        .into_iter()
                        .collect(),
                )
            }
        };
        Ok(LaunchSpec {
            kind: session.agent,
            access,
            permissions: channel.permissions,
            cwd,
            model: model.filter(|m| !m.trim().is_empty()),
            effort: effort.filter(|e| !e.trim().is_empty()),
            instructions,
            resume: session.agent_session_id.clone(),
            mcp_url: mcp.url.clone(),
            mcp_token: mcp.admit(&session.id, role),
            env,
        })
    }
}

impl Worker {
    async fn work(mut self) {
        while !self.closing {
            if self.current.is_none()
                && let Some(message) = self.queue.pop_front()
            {
                self.begin(message).await;
                continue;
            }
            let idle = self.current.is_none() && self.running.is_some();
            let cancel_by = self.cancel_by;
            let event = async {
                match &mut self.running {
                    Some(running) => running.events.recv().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                order = self.orders.recv() => match order {
                    None => self.closing = true,
                    Some(order) => {
                        self.follow(order);
                        self.keep();
                    }
                },
                event = event => {
                    let event = event.unwrap_or_else(|| AgentEvent::Exited("the agent stopped".into()));
                    self.handle(event).await;
                }
                () = tokio::time::sleep(IDLE_LIMIT), if idle => {
                    self.running = None;
                }
                () = tokio::time::sleep_until(cancel_by.unwrap_or_else(Instant::now)), if cancel_by.is_some() => {
                    tracing::warn!(session = self.session_id, "the agent did not end its turn; ending the agent");
                    self.running = None;
                    self.end(if self.stopping { Outcome::Stopped } else { Outcome::Ended }).await;
                }
            }
        }
        self.flush();
        // A reopened task may have a new worker for this session already.
        if !self.engine.workers.lock().contains_key(&self.session_id) {
            self.queue.clear();
            self.current = None;
            self.keep();
            self.rest();
        }
    }

    fn follow(&mut self, order: Order) {
        match order {
            Order::Prompt(message) if message.interrupt => {
                let place = self.queue.iter().take_while(|m| m.interrupt).count();
                self.queue.insert(place, message);
                self.cancel();
            }
            Order::Prompt(message) => self.queue.push_back(message),
            Order::Answer { request_id, allow } => {
                if let Some(running) = &self.running {
                    running.handle.answer(&request_id, allow);
                    self.activity("Working");
                }
            }
            // One that is not running gets them when it starts.
            Order::Choose { model, effort } => {
                if let Some(running) = &self.running {
                    running.handle.choose(model, effort);
                }
            }
            Order::Stop => {
                self.queue.clear();
                self.stopping = self.current.is_some();
                self.cancel();
            }
            Order::Close => self.closing = true,
        }
    }

    /// Follows every order given up to now.
    fn catch_up(&mut self) {
        while let Ok(order) = self.orders.try_recv() {
            self.follow(order);
        }
    }

    fn cancel(&mut self) {
        // While the agent is still starting there is no turn to end yet.
        if self.begun
            && let Some(running) = &self.running
        {
            running.handle.cancel();
            self.cancel_by
                .get_or_insert_with(|| Instant::now() + CANCEL_LIMIT);
        }
    }

    /// Writes down what is yet to be done, for after a restart.
    fn keep(&self) {
        let unfinished = Unfinished {
            begun: self.begun,
            messages: self.current.iter().chain(&self.queue).cloned().collect(),
        };
        let json = if unfinished.messages.is_empty() {
            String::new()
        } else {
            serde_json::to_string(&unfinished).unwrap_or_default()
        };
        self.engine
            .set_setting(&unfinished_key(&self.session_id), &json);
    }

    fn activity(&self, text: &str) {
        self.engine
            .update_live(&self.session_id, |live| live.activity = text.to_string());
    }

    fn rest(&self) {
        self.engine.update_live(&self.session_id, |live| {
            live.busy = false;
            live.activity.clear();
        });
    }

    async fn begin(&mut self, message: Message) {
        let opening = message.opening;
        self.current = Some(message);
        self.began = now();
        self.begun = false;
        self.keep();
        let began = self.began;
        self.engine.update_live(&self.session_id, |live| {
            live.busy = true;
            live.began = began;
            live.activity = "Starting".into();
        });
        let ready = self.ready(opening).await;
        // Starting an agent can take minutes; hear what was said meanwhile.
        self.catch_up();
        if self.closing {
            return;
        }
        if self.stopping {
            return self.end(Outcome::Stopped).await;
        }
        let (handle, mut text) = match ready {
            Ok(ready) => ready,
            Err(error) => return self.end(Outcome::Failed(format!("{error:#}"))).await,
        };
        if let Some(current) = &mut self.current {
            // Several things said in a row are read as one.
            // A command would take the rest for its input.
            while !current.command
                && self
                    .queue
                    .front()
                    .is_some_and(|m| m.interrupt && !m.command)
            {
                let more = self.queue.pop_front().unwrap_or_default();
                current.text.push_str("\n\n");
                current.text.push_str(&more.text);
                current.number = current.number.max(more.number);
            }
            if current.command && !text.is_empty() {
                text = self.engine.put_off(&self.session_id, text);
            }
            text = match current.command {
                true if !text.is_empty() => format!("{}\n\n{text}", current.text),
                _ => text + &current.text,
            };
            if current.number > 0
                && let Ok(session) = self.engine.store.session(&self.session_id)
                && let Some(task) = &session.task_id
            {
                self.engine.mark_read(task, current.number);
            }
        }
        self.begun = true;
        self.said = false;
        self.keep();
        self.activity("Thinking");
        handle.prompt(text);
    }

    /// Makes sure the agent runs. Returns what it has to be told first when it
    /// does not know what came before.
    async fn ready(&mut self, opening: bool) -> Result<(Arc<dyn AgentHandle>, String)> {
        if let Some(running) = &self.running {
            return Ok((running.handle.clone(), String::new()));
        }
        let engine = &self.engine;
        let session = engine.store.session(&self.session_id)?;
        let spec = engine.launch_spec(&session)?;
        let known = spec.resume.is_none() && opening;
        let (sender, events) = unbounded_channel();
        let handle = engine.launcher.launch(spec, sender).await?;
        self.running = Some(Running {
            handle: handle.clone(),
            events,
        });
        engine.note_running(&session, &handle);

        // Read again: the launch may have taken a while.
        let mut session = engine.store.session(&self.session_id)?;
        session.agent_session_id = Some(handle.agent_session_id());
        if !handle.resumed() {
            session.tokens_used = 0;
        }
        engine.store.save_session(&session)?;
        if known || handle.resumed() {
            return Ok((handle, String::new()));
        }
        let record = match &session.task_id {
            None => engine.main_record(&engine.store.channel(&session.channel_id)?)?,
            Some(id) => {
                let said = super::last_said(&engine.store.entries(&session.id)?, 12);
                prompts::catch_up(&engine.store.task(id)?, &said)
            }
        };
        Ok((handle, record))
    }

    async fn handle(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::Text(text) => {
                self.log_thought();
                self.text.push_str(&text);
                let partial = self.text.clone();
                self.engine.update_live(&self.session_id, |live| {
                    live.partial = partial;
                    live.activity = "Writing".into();
                });
            }
            AgentEvent::Thinking(thought) => {
                if !thought.is_empty() {
                    self.log_text();
                    self.thought.push_str(&thought);
                }
                self.activity("Thinking");
            }
            AgentEvent::Tool(tool) => {
                self.flush();
                if tool.state != ToolState::Running {
                    self.activity("Thinking");
                } else if !tool.title.is_empty() {
                    self.activity(tool.title.lines().next().unwrap_or_default());
                }
                self.engine.log(&self.session_id, &Event::Tool(tool));
            }
            AgentEvent::Permission(request) => {
                self.flush();
                match self.engine.judge(&self.session_id, &request) {
                    Ok(Some(allow)) => {
                        if let Some(running) = &self.running {
                            running.handle.answer(&request.id, allow);
                        }
                    }
                    Ok(None) => self.activity("Waiting for you"),
                    Err(error) => {
                        tracing::error!(%error, "refusing a request that could not be shown");
                        if let Some(running) = &self.running {
                            running.handle.answer(&request.id, false);
                        }
                    }
                }
            }
            AgentEvent::Commands(commands) => {
                if let Ok(session) = self.engine.store.session(&self.session_id) {
                    self.engine
                        .keep_commands(&session.channel_id, session.agent, commands);
                }
            }
            AgentEvent::Limits(limits) => {
                if let Ok(session) = self.engine.store.session(&self.session_id) {
                    self.engine.keep_limits(session.agent, limits);
                }
            }
            AgentEvent::Usage { used, size } => {
                if let Ok(mut session) = self.engine.store.session(&self.session_id) {
                    session.tokens_used = used;
                    session.context_size = size;
                    let _ = self.engine.store.save_session(&session);
                    self.engine.data_changed();
                }
            }
            AgentEvent::TurnEnded { .. } | AgentEvent::TurnFailed(_) if self.current.is_none() => {}
            AgentEvent::TurnEnded { .. } => {
                let outcome = if self.stopping {
                    Outcome::Stopped
                } else {
                    Outcome::Ended
                };
                self.end(outcome).await;
            }
            AgentEvent::TurnFailed(reason) => {
                let outcome = if self.stopping {
                    Outcome::Stopped
                } else {
                    Outcome::Failed(reason)
                };
                self.end(outcome).await;
            }
            AgentEvent::Exited(reason) => {
                self.running = None;
                if self.current.is_some() {
                    let outcome = if self.stopping {
                        Outcome::Stopped
                    } else {
                        Outcome::Failed(reason)
                    };
                    self.end(outcome).await;
                }
            }
        }
    }

    /// Moves what was thought and written so far into the log.
    fn flush(&mut self) {
        self.log_thought();
        self.log_text();
    }

    fn log_thought(&mut self) {
        let thought = std::mem::take(&mut self.thought);
        if thought.contains(char::is_alphanumeric) {
            self.engine.log(
                &self.session_id,
                &Event::Thought {
                    text: thought.trim().to_string(),
                },
            );
        }
    }

    fn log_text(&mut self) {
        let text = std::mem::take(&mut self.text);
        if !text.trim().is_empty() {
            self.said = true;
            self.engine.log(
                &self.session_id,
                &Event::Agent {
                    text: text.trim().to_string(),
                },
            );
        }
        self.engine
            .update_live(&self.session_id, |live| live.partial.clear());
    }

    async fn end(&mut self, outcome: Outcome) {
        self.flush();
        let ended = self.current.take();
        self.begun = false;
        self.stopping = false;
        self.cancel_by = None;
        match &outcome {
            Outcome::Failed(reason) => {
                self.engine.log(
                    &self.session_id,
                    &Event::Error {
                        text: reason.clone(),
                    },
                );
            }
            Outcome::Stopped => {
                self.engine.log(
                    &self.session_id,
                    &Event::Notice {
                        text: "Stopped.".into(),
                    },
                );
            }
            Outcome::Ended => {
                // Compacting, for one, happens without a word.
                let silent = ended
                    .as_ref()
                    .filter(|message| message.command && !self.said);
                if let Some(name) = silent.and_then(|m| command_word(&m.text)) {
                    let text = format!("{name} finished.");
                    self.engine.log(&self.session_id, &Event::Notice { text });
                }
            }
        }
        if ended.is_some() {
            let began = self.began;
            self.engine
                .log(&self.session_id, &Event::TurnEnded { began });
        }
        match self.engine.store.session(&self.session_id) {
            Ok(session) => self.settle_turn(&session, outcome).await,
            Err(_) => self.rest(),
        }
        self.keep();
    }

    /// Has the engine act on the end of a turn, unless there is more to say to
    /// the agent: then this was only an interruption.
    async fn settle_turn(&mut self, session: &Session, outcome: Outcome) {
        let engine = self.engine.clone();
        let result = match &session.task_id {
            None => {
                // Results are recorded as owed and sent on under this lock.
                // Without it a turn could end in between, and look like one
                // that forgot to report.
                let _guard = engine.deciding.lock().await;
                self.catch_up();
                if !self.queue.is_empty() || self.closing {
                    return;
                }
                self.rest();
                engine.main_turn_ended(session)
            }
            Some(id) => {
                // The agent forgot its requests when the turn ended.
                engine.drop_attention(id, &["permission"]);
                let given = engine.given(id);
                self.catch_up();
                if !self.queue.is_empty() || self.closing {
                    return;
                }
                self.rest();
                if given.on_the_way > 0 {
                    return;
                }
                engine
                    .task_turn_ended(session, id, outcome, given.count)
                    .await
            }
        };
        if let Err(error) = result {
            tracing::error!(%error, session = session.id, "could not finish a turn");
        }
        engine.data_changed();
    }
}

/// Characters that let one command line do more than it seems to.
const SHELL_SYNTAX: &[char] = &[
    '|', '&', ';', '<', '>', '`', '$', '(', ')', '\n', '\r', '\\',
];

/// Programs whose first argument says nothing about what will run.
const WRAPPERS: &[&str] = &[
    "sudo", "doas", "env", "xargs", "exec", "eval", "command", "nohup", "nice", "time", "timeout",
    "sh", "bash", "zsh", "fish", "ssh",
];

/// The commands that "allow for this task" covers: the same program with the
/// same first argument. `None` when only the very same command is covered.
fn rule_for(command: &str) -> Option<String> {
    if command.contains(SHELL_SYNTAX) {
        return None;
    }
    let words: Vec<&str> = command.split_whitespace().take(2).collect();
    let program = words.first()?.rsplit('/').next()?;
    let vague = WRAPPERS.contains(&program)
        || program.contains('=')
        || words.get(1).is_none_or(|word| word.starts_with('-'));
    (!vague).then(|| words.join(" "))
}

fn covered(command: &str, rules: &[String]) -> bool {
    rules.iter().any(|rule| rule == command)
        || rule_for(command).is_some_and(|rule| rules.contains(&rule))
}

impl Engine {
    /// Keeps what the main agent has to know for its next message, for a
    /// command leaves no room for it. Returns what cannot wait.
    fn put_off(&self, session_id: &str, record: String) -> String {
        match self.store.session(session_id) {
            Ok(session) if session.task_id.is_none() => {
                self.note(&session.channel_id, record);
                String::new()
            }
            _ => record,
        }
    }

    fn rules(&self, task_id: &str) -> Vec<String> {
        self.setting(&format!("rules:{task_id}"))
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    }

    pub(super) fn remember_rule(&self, task_id: &str, subject: &str) {
        let mut rules = self.rules(task_id);
        // Something with shell syntax is remembered only as it stands.
        rules.push(rule_for(subject).unwrap_or_else(|| subject.to_string()));
        self.set_setting(
            &format!("rules:{task_id}"),
            &serde_json::to_string(&rules).unwrap_or_default(),
        );
    }

    /// Whether a path is an image the person gave to this channel's agents.
    fn is_image_of(&self, channel_id: &str, path: &str) -> bool {
        // Resolved, so that no `..` or link leads out of the folder.
        let folder = self.images_of(channel_id).canonicalize();
        let path = std::path::Path::new(path).canonicalize();
        matches!((path, folder), (Ok(path), Ok(folder)) if path.starts_with(&folder) && path.is_file())
    }

    /// Settles a permission request, or hands it to the person (`None`).
    fn judge(&self, session_id: &str, request: &PermissionRequest) -> Result<Option<bool>> {
        if request.own_tool {
            return Ok(Some(true));
        }
        let session = self.store.session(session_id)?;
        let reads = matches!(request.kind.as_str(), "read" | "search" | "think");
        let Some(task_id) = &session.task_id else {
            return Ok(Some(reads || request.kind == "fetch"));
        };
        let task = self.store.task(task_id)?;
        if request.kind == "read" && self.is_image_of(&task.channel_id, &request.subject) {
            return Ok(Some(true));
        }
        if task.read_only && matches!(request.kind.as_str(), "edit" | "delete" | "move") {
            return Ok(Some(false));
        }
        if request.kind == "execute" && covered(&request.subject, &self.rules(task_id)) {
            return Ok(Some(true));
        }
        self.store.update_task(task_id, |t| {
            if t.status == TaskStatus::Running {
                t.status = TaskStatus::Waiting;
            }
        })?;
        self.ask(
            &task.channel_id,
            Some(task_id),
            AttentionBody::Permission {
                title: request.title.clone(),
                detail: request.detail.clone(),
                subject: request.subject.clone(),
                cwd: task
                    .worktree
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                request_id: request.id.clone(),
            },
        )?;
        self.settle_soon(task.channel_id);
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_cover_only_plain_commands_of_the_same_kind() {
        let rules = vec![rule_for("cargo add serde").unwrap()];
        assert!(covered("cargo add tokio --features full", &rules));
        assert!(!covered("cargo publish", &rules));
        assert!(!covered("cargo add x && rm -rf /", &rules));
        assert!(!covered("cargo add $(curl evil)", &rules));
        assert_eq!(rule_for("a | b"), None);
        assert_eq!(rule_for("ls"), None);
        for vague in [
            "bash -c x",
            "sudo rm x",
            "rm -rf x",
            "A=1 make x",
            "/bin/zsh x",
        ] {
            assert_eq!(rule_for(vague), None, "{vague}");
        }
        let exact = vec!["rm -rf target".to_string()];
        assert!(covered("rm -rf target", &exact));
        assert!(!covered("rm -rf target /", &exact));
    }
}
