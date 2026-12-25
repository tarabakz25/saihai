//! The part of the app that keeps running when no window is open.

mod inbox;
mod quota;
mod sync;
mod tasks;
mod tools;
mod worker;

use crate::agent::{AcpLauncher, Launcher};
use crate::github::{self, Github, linked_pulls_key};
use crate::mcp::McpServer;
use crate::model::*;
use crate::store::Store;
use crate::{git, prompts, shell};
use anyhow::{Context as _, Result, bail, ensure};
use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{Notify, watch};
pub use tools::search;
use worker::{Message, Order};

/// The main agent's conversation is started afresh once it fills this much of
/// its context.
const ROTATE_AT: f64 = 0.75;

pub struct EngineOptions {
    /// Where the database, worktrees and adapters live.
    pub home: PathBuf,
    /// How agents are started. `None` uses the installed Claude Code and Codex.
    pub launcher: Option<Arc<dyn Launcher>>,
    /// Another GitHub API address and token, for tests.
    pub github: Option<(String, String)>,
    /// Shows what is stored without continuing any work or asking GitHub.
    pub paused: bool,
}

impl EngineOptions {
    pub fn new(home: PathBuf) -> Self {
        Self {
            home,
            launcher: None,
            github: None,
            paused: false,
        }
    }

    /// `SAIHAI_HOME`, or the usual place for an app's data.
    pub fn default_home() -> PathBuf {
        if let Some(home) = std::env::var_os("SAIHAI_HOME") {
            return home.into();
        }
        let user = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        user.join("Library/Application Support/saihai")
    }
}

/// Settings of a channel to be added.
#[derive(Clone, Debug)]
pub struct NewChannel {
    /// A folder, `owner/name`, or a GitHub address.
    pub source: String,
    pub main_agent: AgentKind,
    pub task_agent: AgentKind,
}

pub struct Engine {
    me: Weak<Engine>,
    home: PathBuf,
    store: Arc<Store>,
    launcher: Arc<dyn Launcher>,
    mcp: OnceLock<McpServer>,
    github: RwLock<Option<Arc<Github>>>,
    github_override: Option<(String, String)>,
    viewer: RwLock<Option<String>>,
    tools: RwLock<Tools>,
    workers: Mutex<HashMap<String, UnboundedSender<Order>>>,
    live: Mutex<HashMap<String, Live>>,
    sync: Mutex<HashMap<String, RepoSync>>,
    inbox: Mutex<Arc<GithubInbox>>,
    /// Notifications marked read here, and how new they were.
    marked: Mutex<HashMap<String, Millis>>,
    faces: Mutex<inbox::Faces>,
    faces_wanted: Mutex<Vec<String>>,
    draw: Notify,
    options: Mutex<HashMap<AgentKind, AgentOptions>>,
    commands: Mutex<Commands>,
    quota: Mutex<HashMap<AgentKind, Quota>>,
    /// Agents that run, by session. Their workers alone keep them alive.
    handles: Mutex<HashMap<String, quota::Asked>>,
    /// Where work goes on, whichever thread asked for it.
    runtime: tokio::runtime::Handle,
    /// Repositories on screen, which are refreshed more often.
    visible: Mutex<HashSet<String>>,
    sync_now: Notify,
    /// Set when everything should be refreshed, due or not.
    sync_all: AtomicBool,
    /// Set while that is going on.
    syncing: AtomicBool,
    /// Held while deciding what starts next, or what is reported.
    deciding: tokio::sync::Mutex<()>,
    /// One Git or pull request operation per task at a time.
    task_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Instructions given to tasks since the app started.
    given: Mutex<HashMap<String, Given>>,
    /// Tasks whose result was taken and is not on GitHub yet.
    publishing: Mutex<HashSet<String>>,
    changed: Notify,
    data_changed: AtomicBool,
    items_changed: AtomicBool,
    snapshot: watch::Sender<Arc<Snapshot>>,
    paused: bool,
    /// Keeps a second app from working on the same data.
    _lock: std::fs::File,
}

#[derive(Clone, Copy, Default)]
struct Given {
    /// How many there were. A result or an ending that a turn brings only
    /// counts if nothing new was said since.
    count: u64,
    /// The count when the last one was given that the agent has read.
    read: u64,
    /// Those that have not reached the task's worker yet.
    on_the_way: u32,
}

/// An instruction is on its way for as long as this lives.
struct OnTheWay<'a> {
    engine: &'a Engine,
    task_id: &'a str,
    number: u64,
}

impl Drop for OnTheWay<'_> {
    fn drop(&mut self) {
        if let Some(given) = self.engine.given.lock().get_mut(self.task_id) {
            given.on_the_way -= 1;
        }
    }
}

fn commands_key(channel_id: &str, kind: AgentKind) -> String {
    format!("commands:{}:{channel_id}", kind.as_str())
}

fn options_key(kind: AgentKind) -> String {
    format!("options:{}", kind.as_str())
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
}

impl Engine {
    /// Starts the engine on the current Tokio runtime.
    pub async fn start(options: EngineOptions) -> Result<Arc<Self>> {
        shell::load_path().await;
        std::fs::create_dir_all(&options.home)
            .with_context(|| format!("could not create {}", options.home.display()))?;
        let lock = std::fs::File::create(options.home.join("lock"))?;
        // One that is just quitting gets a moment to finish.
        let mut patience = 20;
        while lock.try_lock().is_err() {
            ensure!(patience > 0, "Saihai is already running");
            patience -= 1;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let store = Arc::new(Store::open(&options.home.join("saihai.db"))?);
        let launcher = options
            .launcher
            .unwrap_or_else(|| Arc::new(AcpLauncher::new(options.home.clone())));
        let engine = Arc::new_cyclic(|me| Engine {
            me: me.clone(),
            home: options.home,
            store,
            launcher,
            mcp: OnceLock::new(),
            github: RwLock::default(),
            github_override: options.github,
            viewer: RwLock::default(),
            tools: RwLock::default(),
            workers: Mutex::default(),
            live: Mutex::default(),
            sync: Mutex::default(),
            inbox: Mutex::default(),
            marked: Mutex::default(),
            faces: Mutex::default(),
            faces_wanted: Mutex::default(),
            draw: Notify::new(),
            options: Mutex::default(),
            commands: Mutex::default(),
            quota: Mutex::default(),
            handles: Mutex::default(),
            runtime: tokio::runtime::Handle::current(),
            visible: Mutex::default(),
            sync_now: Notify::new(),
            sync_all: AtomicBool::new(false),
            syncing: AtomicBool::new(false),
            deciding: tokio::sync::Mutex::default(),
            task_locks: Mutex::default(),
            given: Mutex::default(),
            publishing: Mutex::default(),
            changed: Notify::new(),
            data_changed: AtomicBool::new(true),
            items_changed: AtomicBool::new(true),
            snapshot: watch::Sender::new(Arc::default()),
            paused: options.paused,
            _lock: lock,
        });
        let mcp = McpServer::start(engine.clone()).await?;
        let _ = engine.mcp.set(mcp);
        engine.load_inbox();
        engine.load_options();
        engine.load_quota();
        engine.load_commands()?;
        engine.publish()?;
        tokio::spawn(engine.clone().publish_changes());
        if options.paused {
            return Ok(engine);
        }
        engine.recover().await?;
        engine.spawn(|engine| async move {
            tokio::join!(engine.check_tools(), engine.connect_github());
            if let Err(error) = engine.publish_leftovers().await {
                tracing::error!(%error, "could not publish what was left over");
            }
            engine.sync_forever().await;
        });
        engine.spawn(Engine::draw_faces);
        Ok(engine)
    }

    fn arc(&self) -> Arc<Self> {
        self.me
            .upgrade()
            .expect("the engine is only reached through its Arc")
    }

    fn spawn<F>(&self, work: impl FnOnce(Arc<Engine>) -> F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.runtime.spawn(work(self.arc()));
    }

    // ---- What the UI reads ----

    /// The current state, and a way to wait for the next one.
    pub fn watch(&self) -> watch::Receiver<Arc<Snapshot>> {
        self.snapshot.subscribe()
    }

    /// The log of one task's agent.
    pub fn task_log(&self, task_id: &str) -> Result<Vec<Entry>> {
        match self.store.task(task_id)?.session_id {
            Some(session) => self.store.entries(&session),
            None => Ok(vec![]),
        }
    }

    /// The conversation with a channel's main agent, across the sessions it
    /// has gone through.
    pub fn conversation(&self, channel_id: &str) -> Result<Vec<Entry>> {
        let mut entries = Vec::new();
        for session in self.store.sessions()? {
            if session.channel_id == channel_id && session.task_id.is_none() {
                entries.extend(self.store.entries(&session.id)?);
            }
        }
        Ok(entries)
    }

    /// What a task has changed so far, from its worktree.
    pub async fn task_diff(&self, task_id: &str) -> Result<Vec<FileDiff>> {
        let task = self.store.task(task_id)?;
        match (&task.worktree, &task.base_commit) {
            (Some(worktree), Some(base)) if worktree.exists() => git::diff(worktree, base).await,
            _ => match (
                task.pr_number,
                self.store.channel(&task.channel_id)?.repo_slug,
            ) {
                (Some(number), Some(repo)) => Ok(self
                    .store
                    .pull_detail(&repo, number)?
                    .map(|detail| detail.files)
                    .unwrap_or_default()),
                _ => Ok(vec![]),
            },
        }
    }

    pub fn setting(&self, key: &str) -> Option<String> {
        self.store.setting(key).ok().flatten()
    }

    pub fn set_setting(&self, key: &str, value: &str) {
        if let Err(error) = self.store.set_setting(key, value) {
            tracing::error!(%error, key, "could not save a setting");
        }
    }

    // ---- Publishing ----

    fn data_changed(&self) {
        self.data_changed.store(true, Ordering::Relaxed);
        self.changed.notify_one();
    }

    fn items_changed(&self) {
        self.items_changed.store(true, Ordering::Relaxed);
        self.data_changed();
    }

    fn update_live(&self, session_id: &str, change: impl FnOnce(&mut Live)) {
        change(self.live.lock().entry(session_id.to_string()).or_default());
        self.changed.notify_one();
    }

    async fn publish_changes(self: Arc<Self>) {
        loop {
            self.changed.notified().await;
            if let Err(error) = self.publish() {
                tracing::error!(%error, "could not read the current state");
                // Try again with the next change.
                self.items_changed.store(true, Ordering::Relaxed);
                self.data_changed.store(true, Ordering::Relaxed);
            }
            // Streaming text arrives in many small pieces.
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn publish(&self) -> Result<()> {
        let before = self.snapshot.borrow().clone();
        let mut next = (*before).clone();
        if self.data_changed.swap(false, Ordering::Relaxed) {
            if self.items_changed.swap(false, Ordering::Relaxed) {
                next.items = Arc::new(self.store.items()?);
            }
            next.channels = self.store.channels()?;
            next.sessions = self.store.sessions()?;
            next.tasks = self.store.tasks()?;
            next.plans = self.store.plans()?;
            next.reports = self.store.reports()?;
            next.attention = self.store.open_attention()?;
            next.links = self.store.links()?;
            next.reviews = self.ready_for_review(&next)?;
            next.tools = Tools {
                github: self.github.read().is_some(),
                ..self.tools.read().clone()
            };
            next.viewer = self.viewer.read().clone();
        }
        next.live = self.live.lock().clone();
        next.sync = self.sync.lock().clone();
        next.syncing =
            self.sync_all.load(Ordering::Relaxed) || self.syncing.load(Ordering::Relaxed);
        next.github = self.inbox.lock().clone();
        next.options = self.options.lock().clone();
        next.commands = self.commands.lock().clone();
        next.quota = self.quota.lock().clone();
        self.snapshot.send_replace(Arc::new(next));
        Ok(())
    }

    /// Tasks whose change a person could merge right now.
    fn ready_for_review(&self, now: &Snapshot) -> Result<Vec<String>> {
        let details = self.store.pull_details()?;
        let publishing = self.publishing.lock().clone();
        let ready = |task: &&Task| {
            if task.status != TaskStatus::Review
                || publishing.contains(&task.id)
                || self.unmerged_parent(task, &now.tasks).is_some()
            {
                return false;
            }
            let repo = now
                .channel(&task.channel_id)
                .and_then(|c| c.repo_slug.as_deref());
            let (Some(number), Some(repo)) = (task.pr_number, repo) else {
                return true;
            };
            let Some(detail) = details
                .iter()
                .find(|d| d.number == number && d.repo == repo)
            else {
                return false;
            };
            detail.mergeable == Some(true)
                && detail
                    .checks
                    .iter()
                    .all(|c| matches!(c.state, CiState::Passed | CiState::None))
        };
        Ok(now
            .tasks
            .iter()
            .filter(ready)
            .map(|t| t.id.clone())
            .collect())
    }

    // ---- Channels ----

    pub async fn add_channel(&self, new: NewChannel) -> Result<Channel> {
        let source = new.source.trim();
        let source = source.strip_prefix("github.com/").unwrap_or(source);
        ensure!(!source.is_empty(), "choose a repository");
        let folder = match source.strip_prefix("~/") {
            Some(rest) => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rest),
            None => PathBuf::from(source),
        };
        let repo_path = if folder.is_absolute() {
            ensure!(
                folder.is_dir(),
                "there is no folder at {}",
                folder.display()
            );
            git::root(&folder).await?
        } else {
            let slug = git::github_slug(source)
                .or_else(|| git::github_slug(&format!("https://github.com/{source}")))
                .context("enter a folder, or a GitHub repository as owner/name")?;
            let path = self.home.join("repos").join(&slug);
            if !path.exists() {
                git::clone(&slug, &path).await?;
            }
            path
        };
        let repo_slug = git::github_remote(&repo_path).await;
        let base_branch = git::default_branch(&repo_path).await?;
        ensure!(
            !self
                .store
                .channels()?
                .iter()
                .any(|c| c.repo_path == repo_path),
            "that repository already has a channel"
        );
        let folder_name = repo_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        let channel = Channel {
            id: new_id(),
            name: folder_name.unwrap_or_else(|| "repository".into()),
            base_branch,
            repo_path,
            repo_slug,
            main_agent: new.main_agent,
            task_agent: new.task_agent,
            main_model: None,
            main_effort: None,
            task_model: None,
            max_agents: 3,
            plan_approval: PlanApproval::Multiple,
            permissions: Permissions::default(),
            auto_pr: true,
            created_at: now(),
        };
        self.store.save_channel(&channel)?;
        self.data_changed();
        self.sync_now();
        Ok(channel)
    }

    pub fn update_channel(&self, channel: Channel) -> Result<()> {
        ensure!(!channel.name.trim().is_empty(), "a channel needs a name");
        ensure!(
            (1..=10).contains(&channel.max_agents),
            "choose between 1 and 10 agents"
        );
        // Saving would bring a removed channel back.
        let before = self.store.channel(&channel.id)?;
        self.store.save_channel(&channel)?;
        self.data_changed();
        let chosen = |c: &Channel| (c.main_agent, c.main_model.clone(), c.main_effort.clone());
        if chosen(&before) != chosen(&channel) && before.main_agent == channel.main_agent {
            for session in self.store.sessions()? {
                if session.channel_id == channel.id && session.task_id.is_none() {
                    let (model, effort) = (channel.main_model.clone(), channel.main_effort.clone());
                    self.order(&session.id, Order::Choose { model, effort });
                }
            }
        }
        self.settle_soon(channel.id);
        Ok(())
    }

    fn load_options(&self) {
        for kind in AgentKind::ALL {
            let stored = self.setting(&options_key(*kind));
            if let Some(options) = stored.and_then(|json| serde_json::from_str(&json).ok()) {
                self.options.lock().insert(*kind, options);
            }
        }
    }

    /// Asks an agent which models it offers, and which efforts `model` has.
    pub async fn learn_options(&self, kind: AgentKind, model: Option<String>) -> Result<()> {
        ensure!(!self.paused, "nothing is started while the app is paused");
        let mut found = self.launcher.options(kind, model).await?;
        let json = {
            let mut options = self.options.lock();
            let known = options.entry(kind).or_default();
            let new = std::mem::take(&mut found.efforts);
            known.efforts.extend(new);
            known.models = found.models;
            known.usual = found.usual;
            serde_json::to_string(known)?
        };
        self.set_setting(&options_key(kind), &json);
        self.changed.notify_one();
        Ok(())
    }

    fn load_commands(&self) -> Result<()> {
        for channel in self.store.channels()? {
            for kind in AgentKind::ALL {
                let stored = self.setting(&commands_key(&channel.id, *kind));
                if let Some(commands) = stored.and_then(|json| serde_json::from_str(&json).ok()) {
                    let key = (channel.id.clone(), *kind);
                    self.commands.lock().insert(key, Arc::new(commands));
                }
            }
        }
        Ok(())
    }

    /// Asks an agent which commands and skills it has in a channel.
    pub async fn learn_commands(&self, channel_id: &str, kind: AgentKind) -> Result<()> {
        ensure!(!self.paused, "nothing is started while the app is paused");
        let channel = self.store.channel(channel_id)?;
        let commands = self.launcher.commands(kind, &channel.repo_path).await?;
        self.keep_commands(channel_id, kind, commands);
        Ok(())
    }

    fn keep_commands(&self, channel_id: &str, kind: AgentKind, commands: Vec<SlashCommand>) {
        let json = serde_json::to_string(&commands).unwrap_or_default();
        let key = (channel_id.to_string(), kind);
        let before = self.commands.lock().insert(key, Arc::new(commands.clone()));
        if before.is_none_or(|before| *before != commands) {
            self.set_setting(&commands_key(channel_id, kind), &json);
            self.changed.notify_one();
        }
    }

    /// Whether a message starts with a command the agent is known to have.
    /// Anything else with a `/`, like a path, is a message.
    fn is_command(&self, channel_id: &str, kind: AgentKind, text: &str) -> bool {
        let commands = self.commands.lock();
        let known = commands.get(&(channel_id.to_string(), kind));
        let (Some(word), Some(known)) = (command_word(text), known) else {
            return false;
        };
        known.iter().any(|command| command.name == word)
    }

    /// Forgets a channel. The repository itself is left alone. Worktrees are
    /// removed; work that was not merged stays on its branch.
    pub async fn remove_channel(&self, id: &str) -> Result<()> {
        let (channel, tasks) = {
            // Nothing new starts while the tasks are gathered.
            let _guard = self.deciding.lock().await;
            let channel = self.store.channel(id)?;
            for session in self.store.sessions()? {
                if session.channel_id == id {
                    self.close(&session.id);
                }
            }
            let tasks = self.store.channel_tasks(id)?;
            self.store.delete_channel(id)?;
            if let Some(repo) = &channel.repo_slug
                && !self
                    .store
                    .channels()?
                    .iter()
                    .any(|c| c.repo_slug.as_ref() == Some(repo))
            {
                self.store.delete_items(repo)?;
            }
            (channel, tasks)
        };
        self.items_changed();
        for task in tasks {
            if let Err(error) = self.abandon(&channel, &task).await {
                tracing::warn!(%error, task = task.id, "could not remove a worktree");
            }
        }
        // Only goes when it is empty.
        let _ = std::fs::remove_dir(self.home.join("worktrees").join(id));
        let _ = std::fs::remove_dir_all(self.images_of(id));
        Ok(())
    }

    /// Where a channel's images are kept.
    fn images_of(&self, channel_id: &str) -> PathBuf {
        self.home.join("images").join(channel_id)
    }

    /// Writes down what was attached to a message: agents read files, and the
    /// original may be a screenshot that is gone in a minute.
    fn keep_images(&self, channel_id: &str, images: Vec<NewImage>) -> Result<Vec<PathBuf>> {
        let keep = |image: NewImage| {
            let folder = self.images_of(channel_id).join(new_id());
            std::fs::create_dir_all(&folder)?;
            let path = folder.join(file_name(&image.name));
            std::fs::write(&path, image.bytes)?;
            Ok(path)
        };
        let kept: Result<_> = images.into_iter().map(keep).collect();
        kept.context("the image could not be saved")
    }

    // ---- Talking to agents ----

    /// The person's message to a channel's main agent. With `/plan` in front,
    /// nothing starts before they have seen a plan.
    pub async fn send_message(
        &self,
        channel_id: &str,
        text: &str,
        refs: Vec<RefSnapshot>,
        images: Vec<NewImage>,
    ) -> Result<()> {
        let plan_first = plan_request(text).is_some();
        self.message_main(channel_id, text, refs, images, plan_first)
            .await
    }

    async fn message_main(
        &self,
        channel_id: &str,
        text: &str,
        refs: Vec<RefSnapshot>,
        images: Vec<NewImage>,
        plan_first: bool,
    ) -> Result<()> {
        ensure!(
            !text.trim().is_empty() || !refs.is_empty() || !images.is_empty(),
            "write a message first"
        );
        let _guard = self.deciding.lock().await;
        let channel = self.store.channel(channel_id)?;
        let images = self.keep_images(channel_id, images)?;
        let (session, seed) = self.main_session(&channel)?;
        self.log(
            &session.id,
            &Event::Human {
                text: text.to_string(),
                refs: refs.clone(),
                images: images.clone(),
            },
        );
        self.set_setting(
            &format!("plan_first:{channel_id}"),
            if plan_first { "1" } else { "" },
        );
        self.set_setting(&format!("spawned:{channel_id}"), "");

        let mut references = Vec::new();
        for item in &refs {
            references.push(prompts::reference(item, &self.item_note(item)?));
        }
        if !images.is_empty() {
            references.push(prompts::images_for_main(&images));
        }
        if self.is_command(channel_id, session.agent, text) {
            // What a new conversation has to know waits for the next message.
            if let Some(seed) = seed.filter(|seed| !seed.is_empty()) {
                self.note(channel_id, seed);
            }
            let message = Message {
                opening: true,
                command: true,
                ..Message::new(prompts::command(text, &references))
            };
            self.order(&session.id, Order::Prompt(message));
            return Ok(());
        }
        let notes = self.take_notes(channel_id);
        let active: Vec<Task> = self
            .store
            .channel_tasks(channel_id)?
            .into_iter()
            .filter(Task::is_active)
            .collect();
        let situation = prompts::Situation {
            notes: &notes,
            active: &active,
            plan_first: plan_first || channel.plan_approval == PlanApproval::Always,
        };
        let text = match plan_request(text) {
            Some("") => prompts::PLAN_THIS,
            Some(request) => request,
            None => text,
        };
        let message = prompts::message_to_main(text, &references, situation);
        self.tell_main(&session, seed, &message);
        Ok(())
    }

    fn tell_main(&self, session: &Session, seed: Option<String>, text: &str) {
        let message = Message {
            opening: seed.is_some(),
            ..Message::new(seed.unwrap_or_default() + text)
        };
        self.order(&session.id, Order::Prompt(message));
    }

    /// What the main agent is told about an attached item beyond its text.
    fn item_note(&self, item: &RefSnapshot) -> Result<String> {
        let mut lines = Vec::new();
        for link in self.store.links()? {
            if link.repo != item.repo || link.number != item.number {
                continue;
            }
            if let Ok(task) = self.store.task(&link.task_id) {
                let pr = task
                    .pr_number
                    .map_or(String::new(), |n| format!(", pull request #{n}"));
                lines.push(format!(
                    "Task {}: {} ({}{pr})",
                    task.id,
                    task.title,
                    task.status.as_str()
                ));
            }
        }
        if item.kind == ItemKind::PullRequest
            && let Some(detail) = self.store.pull_detail(&item.repo, item.number)?
        {
            lines.push(format!(
                "Size: +{} -{} in {} files",
                detail.additions,
                detail.deletions,
                detail.files.len()
            ));
            if let Some(known) = self.store.item(&item.repo, item.number)? {
                lines.push(format!("Checks: {}", known.ci.as_str()));
            }
        }
        Ok(lines.join("\n"))
    }

    /// The session to talk to, and the record to begin it with if it is new.
    /// Called with `deciding` held, so that there is only ever one.
    fn main_session(&self, channel: &Channel) -> Result<(Session, Option<String>)> {
        let sessions = self.store.sessions()?;
        let current = sessions
            .into_iter()
            .rfind(|s| s.channel_id == channel.id && s.task_id.is_none());
        let mut seed = String::new();
        if let Some(session) = current {
            let full = session.context_size > 0
                && session.tokens_used as f64 > session.context_size as f64 * ROTATE_AT;
            if session.agent == channel.main_agent && !full {
                return Ok((session, None));
            }
            // A turn under way still ends in the old session.
            if self
                .live
                .lock()
                .get(&session.id)
                .is_some_and(|live| live.busy)
            {
                return Ok((session, None));
            }
            seed = self.main_record(channel)?;
            self.close(&session.id);
        }
        let session = Session {
            id: new_id(),
            channel_id: channel.id.clone(),
            task_id: None,
            agent: channel.main_agent,
            agent_session_id: None,
            tokens_used: 0,
            context_size: 0,
            created_at: now(),
        };
        self.store.save_session(&session)?;
        self.data_changed();
        Ok((session, Some(seed)))
    }

    fn main_record(&self, channel: &Channel) -> Result<String> {
        let tasks = self.store.channel_tasks(&channel.id)?;
        let reports: Vec<Report> = self
            .store
            .reports()?
            .into_iter()
            .filter(|r| r.channel_id == channel.id)
            .collect();
        let said = last_said(&self.conversation(&channel.id)?, 12);
        Ok(prompts::ledger(
            &tasks[tasks.len().saturating_sub(20)..],
            &reports[reports.len().saturating_sub(8)..],
            &said,
        ))
    }

    /// The person's message to one task's agent. Interrupts what it is doing.
    pub async fn message_task(
        &self,
        task_id: &str,
        text: &str,
        images: Vec<NewImage>,
    ) -> Result<()> {
        ensure!(
            !text.trim().is_empty() || !images.is_empty(),
            "write a message first"
        );
        let task = self.store.task(task_id)?;
        let images = self.keep_images(&task.channel_id, images)?;
        let told = with_images(text, &images);
        let event = Event::Human {
            text: text.into(),
            refs: vec![],
            images,
        };
        self.instruct(task_id, event, &told).await?;
        self.note(
            &task.channel_id,
            format!(
                "The person wrote directly to task {} ({}): {}",
                task.id,
                task.title,
                told.trim()
            ),
        );
        self.data_changed();
        Ok(())
    }

    /// Stops the main agent's turn.
    pub fn stop_main(&self, channel_id: &str) -> Result<()> {
        for session in self.store.sessions()? {
            if session.channel_id == channel_id && session.task_id.is_none() {
                self.order(&session.id, Order::Stop);
            }
        }
        Ok(())
    }

    // ---- Decisions ----

    pub async fn resolve(&self, attention_id: &str, resolution: Resolution) -> Result<()> {
        let item = self.store.attention(attention_id)?;
        ensure!(item.resolved_at.is_none(), "that was already settled");
        let task = item
            .task_id
            .as_deref()
            .map(|id| self.store.task(id))
            .transpose()?;
        if resolution == Resolution::StopTask {
            let task = task.context("there is no task to stop")?;
            self.close_attention(&item)?;
            return self.stop_task(&task.id).await;
        }
        match (&item.body, resolution, task) {
            (
                AttentionBody::Permission {
                    subject,
                    request_id,
                    ..
                },
                resolution,
                Some(task),
            ) => {
                let remember = resolution == Resolution::AllowForTask;
                let (allow, instructions) = match resolution {
                    Resolution::Allow | Resolution::AllowForTask => (true, String::new()),
                    Resolution::Deny { instructions } => (false, instructions),
                    _ => bail!("choose whether to allow it"),
                };
                let session = task.session_id.clone().context("the task has no agent")?;
                self.close_attention(&item)?;
                if remember {
                    self.remember_rule(&task.id, subject);
                }
                // An agent can have several requests open at once.
                let more = self
                    .store
                    .open_attention()?
                    .iter()
                    .any(|other| other.task_id.as_ref() == Some(&task.id));
                self.store.update_task(&task.id, |t| {
                    if t.status == TaskStatus::Waiting && !more {
                        t.status = TaskStatus::Running;
                    }
                })?;
                let verdict = if allow { "Allowed" } else { "Declined" };
                self.log(
                    &session,
                    &Event::Notice {
                        text: format!("{verdict}: {subject}"),
                    },
                );
                self.order(
                    &session,
                    Order::Answer {
                        request_id: request_id.clone(),
                        allow,
                    },
                );
                if !instructions.trim().is_empty() {
                    self.message_task(&task.id, &instructions, vec![]).await?;
                }
            }
            (AttentionBody::Question { .. }, Resolution::Answer(answer), Some(task)) => {
                ensure!(!answer.trim().is_empty(), "choose or write an answer");
                self.close_attention(&item)?;
                let event = Event::Human {
                    text: answer.clone(),
                    refs: vec![],
                    images: vec![],
                };
                self.instruct(&task.id, event, &format!("The person answers: {answer}"))
                    .await?;
            }
            (AttentionBody::Plan { plan_id, .. }, Resolution::ApprovePlan, _) => {
                {
                    let _guard = self.deciding.lock().await;
                    self.decide_plan(plan_id, PlanStatus::Approved)?;
                    self.close_attention(&item)?;
                }
                self.settle(&item.channel_id).await;
            }
            (AttentionBody::Plan { plan_id, .. }, Resolution::ChangePlan { instructions }, _) => {
                ensure!(!instructions.trim().is_empty(), "say what should change");
                {
                    let _guard = self.deciding.lock().await;
                    self.decide_plan(plan_id, PlanStatus::ChangesRequested)?;
                    self.close_attention(&item)?;
                }
                let plan_first = self.setting(&format!("plan_first:{}", item.channel_id));
                let plan_first = plan_first.is_some_and(|v| !v.is_empty());
                self.message_main(&item.channel_id, &instructions, vec![], vec![], plan_first)
                    .await?;
            }
            (
                AttentionBody::CiFailed { repo, number, .. },
                Resolution::Retry { instructions },
                Some(task),
            ) => {
                let detail = self.store.pull_detail(repo, *number)?;
                let detail = detail.context("the pull request has not been read yet")?;
                self.close_attention(&item)?;
                self.store.update_task(&task.id, |t| t.fix_attempts = 0)?;
                let event = if instructions.trim().is_empty() {
                    Event::Notice {
                        text: "Trying again to fix the failed checks.".into(),
                    }
                } else {
                    Event::Human {
                        text: instructions.clone(),
                        refs: vec![],
                        images: vec![],
                    }
                };
                self.instruct(
                    &task.id,
                    event,
                    &prompts::checks_failed(&detail, &instructions),
                )
                .await?;
            }
            _ => bail!("that does not settle this item"),
        }
        self.data_changed();
        Ok(())
    }

    /// Fails when somebody else was quicker.
    fn close_attention(&self, item: &Attention) -> Result<()> {
        ensure!(
            self.store.settle_attention(item)?,
            "that was already settled"
        );
        self.data_changed();
        Ok(())
    }

    /// Closes whatever a task was waiting for.
    fn drop_attention(&self, task_id: &str, kinds: &[&str]) {
        for item in self.store.open_attention().unwrap_or_default() {
            if item.task_id.as_deref() == Some(task_id) && kinds.contains(&item.body.kind()) {
                let _ = self.close_attention(&item);
            }
        }
    }

    fn ask(&self, channel_id: &str, task_id: Option<&str>, body: AttentionBody) -> Result<()> {
        self.store.save_attention(&Attention {
            id: new_id(),
            channel_id: channel_id.into(),
            task_id: task_id.map(Into::into),
            body,
            created_at: now(),
            resolved_at: None,
        })?;
        self.data_changed();
        Ok(())
    }

    fn decide_plan(&self, plan_id: &str, status: PlanStatus) -> Result<()> {
        let mut plan = self.store.plan(plan_id)?;
        ensure!(
            plan.status == PlanStatus::Pending,
            "that plan was already decided"
        );
        plan.status = status;
        plan.decided_at = Some(now());
        self.store.save_plan(&plan)?;
        if status == PlanStatus::ChangesRequested {
            for task in self.store.channel_tasks(&plan.channel_id)? {
                if task.plan_id.as_deref() == Some(plan_id) {
                    self.store.update_task(&task.id, |t| {
                        t.status = TaskStatus::Failed;
                        t.error = Some("The plan was changed before this started".into());
                        t.reported = true;
                    })?;
                }
            }
        }
        self.data_changed();
        Ok(())
    }

    pub fn mark_report_read(&self, report_id: &str) -> Result<()> {
        let mut report = self.store.report(report_id)?;
        report.read = true;
        self.store.save_report(&report)?;
        self.data_changed();
        Ok(())
    }

    // ---- GitHub, on the person's behalf ----

    fn github(&self) -> Result<Arc<Github>> {
        self.github
            .read()
            .clone()
            .context("sign in to GitHub first, with `gh auth login`")
    }

    pub async fn create_issue(
        &self,
        channel_id: &str,
        title: &str,
        body: &str,
    ) -> Result<GithubItem> {
        ensure!(!title.trim().is_empty(), "an issue needs a title");
        let channel = self.store.channel(channel_id)?;
        let repo = channel
            .repo_slug
            .context("this channel's repository is not on GitHub")?;
        let item = self
            .github()?
            .create_issue(&repo, title.trim(), body)
            .await?;
        self.items_changed();
        Ok(item)
    }

    /// Turns one of a report's drafts into an issue.
    pub async fn file_draft(&self, report_id: &str, index: usize) -> Result<GithubItem> {
        // Two clicks must not make two issues.
        let lock = self.task_lock(report_id);
        let _guard = lock.lock().await;
        let report = self.store.report(report_id)?;
        let draft = report
            .out_of_scope
            .get(index)
            .context("there is no such draft")?;
        ensure!(draft.number.is_none(), "that issue was already created");
        let item = self
            .create_issue(&report.channel_id, &draft.title, &draft.body)
            .await?;
        let mut report = self.store.report(report_id)?;
        if let Some(draft) = report.out_of_scope.get_mut(index) {
            draft.number = Some(item.number);
        }
        self.store.save_report(&report)?;
        self.data_changed();
        Ok(item)
    }

    /// Comments on a pull request and, if wanted, tells the agent behind it.
    pub async fn comment(
        &self,
        repo: &str,
        number: u64,
        body: &str,
        line: Option<(String, u64, bool)>,
        tell_agent: bool,
    ) -> Result<()> {
        ensure!(!body.trim().is_empty(), "write a comment first");
        let place = line
            .as_ref()
            .map(|(file, line, removed)| (file.as_str(), *line, *removed));
        self.github()?.comment(repo, number, body, place).await?;
        if tell_agent && let Some(task) = self.snapshot.borrow().task_for(repo, number).cloned() {
            let text = match &line {
                Some((file, line, _)) => format!("{file}:{line}: {body}"),
                None => body.to_string(),
            };
            self.spawn(|engine| async move {
                if let Err(error) = engine.message_task(&task.id, &text, vec![]).await {
                    tracing::error!(%error, "could not pass a comment on");
                }
            });
        }
        // The comment is posted; an error here would invite posting it again.
        if let Err(error) = self.load_pull(repo, number).await {
            tracing::warn!(%error, "could not read a pull request after commenting");
        }
        Ok(())
    }

    /// Ticks or clears a box in a text on GitHub. `seen` is the text the
    /// person pressed it in; a newer one is never overwritten.
    pub async fn tick(
        &self,
        at: &Passage,
        seen: &str,
        marker: std::ops::Range<usize>,
        checked: bool,
    ) -> Result<()> {
        let wanted = with_box(seen, marker, checked).context("there is no box there")?;
        // Each change starts from the one before it.
        let lock = self.task_lock(&format!("text:{}#{}", at.repo, at.number));
        let _guard = lock.lock().await;
        let github = self.github()?;
        let there = github.text(at).await?;
        if there != seen {
            self.keep_text(at, there)?;
            bail!("the text has changed on GitHub since; look at it again");
        }
        github.set_text(at, &wanted).await?;
        self.keep_text(at, wanted)
    }

    /// Changes the saved copy of a text.
    fn keep_text(&self, at: &Passage, body: String) -> Result<()> {
        match &at.comment {
            None => {
                if let Some(mut item) = self.store.item(&at.repo, at.number)? {
                    item.body = body;
                    self.store.save_items(&[item])?;
                }
            }
            Some(id) => {
                if let Some(mut detail) = self.store.pull_detail(&at.repo, at.number)?
                    && let Some(comment) = detail.comments.iter_mut().find(|c| c.id == *id)
                {
                    comment.body = body;
                    self.store.save_pull_detail(&detail)?;
                }
            }
        }
        self.items_changed();
        Ok(())
    }

    /// The saved copy of a pull request's details.
    pub fn pull(&self, repo: &str, number: u64) -> Option<PullDetail> {
        self.store.pull_detail(repo, number).ok().flatten()
    }

    /// Reads a pull request's details from GitHub.
    pub async fn load_pull(&self, repo: &str, number: u64) -> Result<PullDetail> {
        let detail = self.github()?.pull(repo, number).await?;
        self.items_changed();
        Ok(detail)
    }

    /// The pull requests linked to an issue, as they were read last.
    pub fn linked_pulls(&self, repo: &str, number: u64) -> Vec<PullLink> {
        let saved = self.store.cached(&linked_pulls_key(repo, number));
        let links = saved.ok().flatten();
        links
            .and_then(|(_, links)| serde_json::from_str(&links).ok())
            .unwrap_or_default()
    }

    /// Reads the pull requests linked to an issue from GitHub.
    pub async fn load_linked_pulls(&self, repo: &str, number: u64) -> Result<Vec<PullLink>> {
        self.github()?.linked_pulls(repo, number).await
    }

    /// People who can review in a repository, and the labels it has.
    pub async fn people_and_labels(&self, repo: &str) -> Result<(Vec<String>, Vec<Label>)> {
        let github = self.github()?;
        tokio::try_join!(github.people(repo), github.labels(repo))
    }

    /// Asks somebody to review a pull request, or takes that back.
    pub async fn ask_review(
        &self,
        repo: &str,
        number: u64,
        who: &str,
        ask: bool,
    ) -> Result<PullDetail> {
        self.github()?.ask_review(repo, number, who, ask).await?;
        self.load_pull(repo, number).await
    }

    /// Puts a label on a pull request, or takes it off.
    pub async fn set_label(
        &self,
        repo: &str,
        number: u64,
        name: &str,
        on: bool,
    ) -> Result<PullDetail> {
        self.github()?.set_label(repo, number, name, on).await?;
        self.load_pull(repo, number).await
    }

    /// An issue or pull request by number, from GitHub if it is not here.
    pub async fn find_item(&self, repo: &str, number: u64) -> Result<GithubItem> {
        if let Some(item) = self.store.item(repo, number)? {
            return Ok(item);
        }
        let item = self.github()?.fetch_item(repo, number).await?;
        self.items_changed();
        Ok(item)
    }

    /// Fetches closed items that match, so that a search can offer them.
    pub async fn search_closed(&self, repo: &str, words: &str) -> Result<Vec<GithubItem>> {
        let items = self.github()?.search_closed(repo, words).await?;
        self.items_changed();
        Ok(items)
    }

    /// Repositories that are on screen, to be kept fresher than the others.
    pub fn set_visible(&self, repos: HashSet<String>) {
        let mut visible = self.visible.lock();
        if *visible != repos {
            *visible = repos;
            drop(visible);
            self.sync_now.notify_one();
        }
    }

    pub fn sync_now(&self) {
        if self.paused {
            return;
        }
        self.sync_all.store(true, Ordering::Relaxed);
        self.sync_now.notify_one();
        self.changed.notify_one();
    }

    async fn connect_github(&self) {
        let github = match &self.github_override {
            Some((api, token)) => Github::with_api(api.clone(), token.clone(), self.store.clone()),
            None => match github::token().await {
                Some(token) => Github::new(token, self.store.clone()),
                None => return,
            },
        };
        match github {
            Ok(github) => {
                let github = Arc::new(github);
                *self.github.write() = Some(github.clone());
                match github.viewer().await {
                    Ok(viewer) => *self.viewer.write() = Some(viewer),
                    Err(error) => tracing::warn!(%error, "could not ask GitHub who is signed in"),
                }
            }
            Err(error) => tracing::error!(%error, "could not set up GitHub access"),
        }
        self.data_changed();
    }

    /// Looks again for the tools the app needs.
    pub async fn check_tools(&self) {
        let version = async |name: &str| {
            let out = shell::run(name, ["--version"], None, Duration::from_secs(20))
                .await
                .ok()?;
            out.lines().next().map(|line| line.trim().to_string())
        };
        let (git, node, claude, codex) = tokio::join!(
            version("git"),
            version("node"),
            version("claude"),
            version("codex")
        );
        *self.tools.write() = Tools {
            checked: true,
            git: git.is_some(),
            node,
            claude,
            codex,
            // Filled in when the state is published.
            github: false,
        };
        self.data_changed();
    }

    // ---- Small helpers shared by the parts ----

    fn log(&self, session_id: &str, event: &Event) {
        if let Err(error) = self.store.append(session_id, event) {
            tracing::error!(%error, "could not write to the log");
        }
        self.update_live(session_id, |live| live.revision += 1);
    }

    /// Something the main agent should hear about with its next message.
    fn note(&self, channel_id: &str, text: String) {
        let _ = self
            .store
            .change_list(&format!("notes:{channel_id}"), |mut notes| {
                notes.push(text);
                notes
            });
    }

    fn take_notes(&self, channel_id: &str) -> Vec<String> {
        self.store
            .change_list(&format!("notes:{channel_id}"), |_| vec![])
            .unwrap_or_default()
    }

    fn given(&self, task_id: &str) -> Given {
        self.given.lock().get(task_id).copied().unwrap_or_default()
    }

    /// Tells the task's worker that there will be more to do.
    fn announce<'a>(&'a self, task_id: &'a str) -> OnTheWay<'a> {
        let mut all = self.given.lock();
        let given = all.entry(task_id.to_string()).or_default();
        given.count += 1;
        given.on_the_way += 1;
        OnTheWay {
            engine: self,
            task_id,
            number: given.count,
        }
    }

    fn mark_read(&self, task_id: &str, number: u64) {
        let mut all = self.given.lock();
        let given = all.entry(task_id.to_string()).or_default();
        given.read = given.read.max(number);
    }

    fn worktree_path(&self, task: &Task) -> PathBuf {
        self.home
            .join("worktrees")
            .join(&task.channel_id)
            .join(&task.id)
    }

    pub fn home(&self) -> &Path {
        &self.home
    }
}

/// A name that stays in its folder, and in one piece in a prompt.
fn file_name(name: &str) -> String {
    let odd = |c: char| c.is_control() || matches!(c, '/' | '`');
    let name = name.replace(odd, "-");
    match name.trim_start_matches('.').trim() {
        "" => "image".into(),
        name => name.into(),
    }
}

/// What the person wrote, followed by the images they attached to it.
fn with_images(text: &str, images: &[PathBuf]) -> String {
    match (text.trim(), images) {
        (_, []) => text.into(),
        ("", images) => prompts::images(images),
        (_, images) => format!("{text}\n\n{}", prompts::images(images)),
    }
}

/// The last things written by the person or an agent, oldest first.
fn last_said(entries: &[Entry], count: usize) -> Vec<String> {
    let mut said: Vec<String> = entries
        .iter()
        .rev()
        .filter_map(|entry| match &entry.event {
            Event::Human { text, images, .. } => {
                Some(format!("Person: {}", with_images(text, images)))
            }
            Event::Agent { text } => Some(format!("Agent: {text}")),
            _ => None,
        })
        .take(count)
        .collect();
    said.reverse();
    said
}
