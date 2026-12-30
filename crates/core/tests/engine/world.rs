//! A person, a repository, and an engine whose agents wait for the test to
//! say what they do.

use crate::hub::{Hub, REPO};
use parking_lot::Mutex;
use saihai_core::agent::{
    Access, AgentEvent, AgentHandle, LaunchSpec, Launcher, PermissionRequest,
};
use saihai_core::model::*;
use saihai_core::{Engine, EngineOptions, NewChannel};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;
use tokio::runtime::Runtime;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{oneshot, watch};

/// Generous, because the machine may be busy. Nothing waits this long unless
/// something is broken.
pub const LIMIT: Duration = Duration::from_secs(30);

/// Keeps the person's own shell, Git settings, tokens and agents out of it.
pub fn isolate() -> &'static Path {
    static ONCE: Once = Once::new();
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ONCE.call_once(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("engine");
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        for (name, script) in [
            ("claude", "echo 1.0.0"),
            ("codex", "echo 1.0.0"),
            ("node", "echo v24.0.0"),
            ("gh", "exit 1"),
        ] {
            executable(&dir.join("bin").join(name), script);
        }
        // Called as `shell -l -i -c script`.
        let path = format!("{}/bin:/usr/bin:/bin:/usr/sbin:/sbin", dir.display());
        executable(
            &dir.join("shell"),
            &format!("PATH={path} exec /bin/sh -c \"$4\""),
        );
        std::fs::write(
            dir.join("gitconfig"),
            "[user]\nname = Tester\nemail = tester@example.com\n[init]\ndefaultBranch = main\n\
             [diff]\nnoprefix = true\n[merge]\nff = only\n",
        )
        .unwrap();
        let agent = fake_agent();
        // SAFETY: every test comes through here before it starts anything, and
        // the others wait for the first.
        unsafe {
            std::env::set_var("SHELL", dir.join("shell"));
            std::env::set_var("GIT_CONFIG_GLOBAL", dir.join("gitconfig"));
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
            std::env::set_var("SAIHAI_GITHUB_API", "http://127.0.0.1:1");
            std::env::set_var("SAIHAI_CLAUDE_ACP", &agent);
            std::env::set_var("SAIHAI_CODEX_ACP", &agent);
            std::env::set_var("SAIHAI_FAKE_DELAY_MS", "0");
            std::env::remove_var("GH_TOKEN");
            std::env::remove_var("GITHUB_TOKEN");
        }
        DIR.set(dir).unwrap();
    });
    DIR.get().unwrap()
}

/// Cargo builds the examples along with the tests, but does not say where.
fn fake_agent() -> PathBuf {
    let me = std::env::current_exe().unwrap();
    let mut places = me.ancestors().map(|dir| dir.join("examples/fake_agent"));
    let found = places.find(|path| path.is_file());
    found.unwrap_or_else(|| "run-cargo-build-example-fake_agent-first".into())
}

pub fn executable(path: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {errors}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

// ---- Agents ----

struct TurnState {
    over: AtomicBool,
    cancelled: watch::Sender<bool>,
}

struct Agent {
    spec: LaunchSpec,
    session: String,
    resumed: bool,
    events: UnboundedSender<AgentEvent>,
    turns: UnboundedSender<Turn>,
    current: Mutex<Option<Arc<TurnState>>>,
    asked: Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>,
    alive: Arc<AtomicUsize>,
    chosen: Arc<Mutex<Vec<Chosen>>>,
    quota: Arc<Mutex<Option<Quota>>>,
}

/// A model and an effort.
type Chosen = (Option<String>, Option<String>);

impl Drop for Agent {
    fn drop(&mut self) {
        self.alive.fetch_sub(1, Ordering::SeqCst);
    }
}

impl AgentHandle for Agent {
    fn agent_session_id(&self) -> String {
        self.session.clone()
    }

    fn resumed(&self) -> bool {
        self.resumed
    }

    fn prompt(&self, text: String) {
        let state = Arc::new(TurnState {
            over: AtomicBool::new(false),
            cancelled: watch::Sender::new(false),
        });
        *self.current.lock() = Some(state.clone());
        let _ = self.turns.send(Turn {
            prompt: text,
            spec: self.spec.clone(),
            session: self.session.clone(),
            resumed: self.resumed,
            events: self.events.clone(),
            asked: self.asked.clone(),
            state,
        });
    }

    fn cancel(&self) {
        self.asked.lock().clear();
        let current = self.current.lock().clone();
        if let Some(state) = current
            && !state.over.swap(true, Ordering::SeqCst)
        {
            state.cancelled.send_replace(true);
            let _ = self.events.send(AgentEvent::TurnEnded { cancelled: true });
        }
    }

    fn answer(&self, request_id: &str, allow: bool) {
        if let Some(sender) = self.asked.lock().remove(request_id) {
            let _ = sender.send(allow);
        }
    }

    fn choose(&self, model: Option<String>, effort: Option<String>) {
        self.chosen.lock().push((model, effort));
    }

    fn ask_quota(&self, answer: oneshot::Sender<anyhow::Result<Quota>>) {
        let quota = self.quota.lock().clone();
        let _ = answer.send(quota.ok_or_else(|| anyhow::anyhow!("not signed in")));
    }
}

/// One turn of an agent, in the hands of the test.
pub struct Turn {
    pub prompt: String,
    pub spec: LaunchSpec,
    pub session: String,
    pub resumed: bool,
    events: UnboundedSender<AgentEvent>,
    asked: Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>,
    state: Arc<TurnState>,
}

impl Turn {
    pub fn is_main(&self) -> bool {
        self.spec.access == Access::Look
    }

    /// The id of the task this agent works on.
    pub fn task(&self) -> String {
        assert!(!self.is_main());
        let name = self.spec.cwd.file_name().unwrap();
        name.to_string_lossy().into_owned()
    }

    pub fn say(&self, text: &str) {
        self.emit(AgentEvent::Text(text.into()));
    }

    pub fn emit(&self, event: AgentEvent) {
        let _ = self.events.send(event);
    }

    pub fn write(&self, file: &str, text: &str) {
        let path = self.spec.cwd.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// Calls one of the app's tools, over HTTP as an agent does.
    pub async fn call(&self, tool: &str, args: Value) -> Result<String, String> {
        call_tool(&self.spec.mcp_url, &self.spec.mcp_token, tool, args).await
    }

    pub async fn submit(&self, summary: &str) -> Result<String, String> {
        let args = json!({ "summary": summary, "verification": "cargo test: 3 passed" });
        self.call("submit_result", args).await
    }

    /// Asks for permission. The answer is an error when the request dies.
    pub fn ask(&self, kind: &str, subject: &str) -> oneshot::Receiver<bool> {
        let id = uuid::Uuid::new_v4().to_string();
        let (sender, answer) = oneshot::channel();
        self.asked.lock().insert(id.clone(), sender);
        self.emit(AgentEvent::Permission(PermissionRequest {
            id,
            title: subject.into(),
            kind: kind.into(),
            subject: subject.into(),
            detail: String::new(),
            own_tool: false,
        }));
        answer
    }

    pub async fn allowed(&self, kind: &str, subject: &str) -> bool {
        let answer = tokio::time::timeout(LIMIT, self.ask(kind, subject)).await;
        answer.expect("nobody answered").expect("the request died")
    }

    /// Hands in and ends the turn.
    pub async fn done(self, summary: &str) {
        self.submit(summary).await.unwrap();
        self.end();
    }

    pub fn end(self) {
        if !self.state.over.swap(true, Ordering::SeqCst) {
            self.emit(AgentEvent::TurnEnded { cancelled: false });
        }
    }

    pub fn crash(self, reason: &str) {
        self.state.over.store(true, Ordering::SeqCst);
        self.emit(AgentEvent::Exited(reason.into()));
    }

    pub async fn cancelled(&self) {
        let mut cancelled = self.state.cancelled.subscribe();
        let seen = tokio::time::timeout(LIMIT, cancelled.wait_for(|c| *c)).await;
        seen.expect("the turn was not cancelled").unwrap();
    }
}

pub async fn call_tool(url: &str, token: &str, tool: &str, args: Value) -> Result<String, String> {
    let message = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": tool, "arguments": args },
    });
    let request = reqwest::Client::new().post(url).bearer_auth(token);
    let answer: Value = request
        .json(&message)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let text = answer["result"]["content"][0]["text"].as_str();
    let text = text
        .unwrap_or_else(|| panic!("no result: {answer}"))
        .to_string();
    if answer["result"]["isError"] == true {
        Err(text)
    } else {
        Ok(text)
    }
}

#[derive(Default)]
pub struct Agents {
    turns: Mutex<Option<UnboundedSender<Turn>>>,
    /// Reasons for the next launches to fail.
    pub refuse: Mutex<Vec<String>>,
    /// Whether an old conversation can be picked up again.
    pub forget: AtomicBool,
    pub launches: AtomicUsize,
    alive: Arc<AtomicUsize>,
    /// What running agents were told to go on with.
    pub chosen: Arc<Mutex<Vec<Chosen>>>,
    /// What running agents say about their account's limits.
    pub quota: Arc<Mutex<Option<Quota>>>,
}

#[async_trait::async_trait]
impl Launcher for Agents {
    async fn launch(
        &self,
        spec: LaunchSpec,
        events: UnboundedSender<AgentEvent>,
    ) -> anyhow::Result<Arc<dyn AgentHandle>> {
        self.launches.fetch_add(1, Ordering::SeqCst);
        if let Some(reason) = self.refuse.lock().pop() {
            anyhow::bail!(reason);
        }
        let old = spec
            .resume
            .clone()
            .filter(|_| !self.forget.load(Ordering::SeqCst));
        self.alive.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(Agent {
            resumed: old.is_some(),
            session: old.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            spec,
            events,
            turns: self.turns.lock().clone().unwrap(),
            current: Mutex::default(),
            asked: Arc::default(),
            alive: self.alive.clone(),
            chosen: self.chosen.clone(),
            quota: self.quota.clone(),
        }))
    }

    async fn options(&self, _: AgentKind, _: Option<String>) -> anyhow::Result<AgentOptions> {
        Ok(AgentOptions::default())
    }

    async fn commands(&self, _: AgentKind, _: &Path) -> anyhow::Result<Vec<SlashCommand>> {
        let command = |name: &str, skill| SlashCommand {
            name: name.into(),
            skill,
            ..Default::default()
        };
        Ok(vec![command("/compact", false), command("/tidy", true)])
    }
}

// ---- The world ----

pub struct World {
    pub dir: tempfile::TempDir,
    pub repo: PathBuf,
    pub hub: Option<Hub>,
    pub agents: Arc<Agents>,
    pub channel: Channel,
    turns: UnboundedReceiver<Turn>,
    /// Turns that came while the test waited for another one.
    early: Vec<Turn>,
    // The engine has a runtime of its own, so that ending it is as sudden as
    // the app being killed.
    engine: Option<(Runtime, Arc<Engine>)>,
}

impl World {
    /// A repository on GitHub.
    pub async fn new() -> Self {
        Self::create(true, false).await
    }

    /// A repository with no remote at all.
    pub async fn local() -> Self {
        Self::create(false, false).await
    }

    /// Agents are processes that speak ACP, which the test cannot move.
    pub async fn with_processes() -> Self {
        Self::create(true, true).await
    }

    async fn create(on_github: bool, processes: bool) -> Self {
        isolate();
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("app");
        std::fs::create_dir(&repo).unwrap();
        // Git reports real paths, and the temporary folder is behind a link.
        let repo = repo.canonicalize().unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README.md"), "one\ntwo\nthree\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "first"]);
        let mut hub = None;
        if on_github {
            let origin = dir.path().join("origin.git");
            git(dir.path(), &["clone", "-q", "--bare", "app", "origin.git"]);
            let from = format!("url.{}.insteadOf", origin.display());
            git(&repo, &["config", &from, "https://github.com/me/app.git"]);
            git(
                &repo,
                &["remote", "add", "origin", "https://github.com/me/app.git"],
            );
            hub = Some(Hub::start(&origin).await);
        }
        let agents = Arc::new(Agents::default());
        let launcher = (!processes).then(|| agents.clone());
        let (engine, turns) = start(dir.path(), &hub, &agents, launcher).await;
        let mut world = World {
            dir,
            repo,
            hub,
            agents,
            channel: placeholder(),
            turns,
            early: vec![],
            engine: Some(engine),
        };
        let source = world.repo.display().to_string();
        let added = world.run(|engine| async move {
            let (main_agent, task_agent) = (AgentKind::Claude, AgentKind::Codex);
            engine
                .add_channel(NewChannel {
                    source,
                    main_agent,
                    task_agent,
                })
                .await
        });
        world.channel = added.await.unwrap();
        if on_github {
            assert_eq!(world.channel.repo_slug.as_deref(), Some(REPO));
            world
                .until("GitHub", |s| s.tools.github && s.sync.contains_key(REPO))
                .await;
        }
        world
    }

    pub fn hub(&self) -> &Hub {
        self.hub.as_ref().unwrap()
    }

    pub fn engine(&self) -> &Arc<Engine> {
        &self.engine.as_ref().unwrap().1
    }

    /// Runs something on the engine's own runtime.
    pub async fn run<F>(&self, work: impl FnOnce(Arc<Engine>) -> F) -> F::Output
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let (runtime, engine) = self.engine.as_ref().unwrap();
        runtime.spawn(work(engine.clone())).await.unwrap()
    }

    pub async fn stop_engine(&mut self) {
        let (runtime, engine) = self.engine.take().unwrap();
        let left = Arc::downgrade(&engine);
        drop(engine);
        let ended = tokio::task::spawn_blocking(move || runtime.shutdown_timeout(LIMIT));
        ended.await.unwrap();
        assert_eq!(left.strong_count(), 0, "something outlived the engine");
        self.early.clear();
    }

    /// The app is killed and started again.
    pub async fn restart(&mut self) {
        if self.engine.is_some() {
            self.stop_engine().await;
        }
        let launcher = Some(self.agents.clone());
        let (engine, turns) = start(self.dir.path(), &self.hub, &self.agents, launcher).await;
        self.engine = Some(engine);
        self.turns = turns;
    }

    pub fn now(&self) -> Arc<Snapshot> {
        self.engine().watch().borrow().clone()
    }

    /// Waits for the published state to be as wanted.
    pub async fn until(&self, what: &str, wanted: impl Fn(&Snapshot) -> bool) -> Arc<Snapshot> {
        let mut states = self.engine().watch();
        let found = tokio::time::timeout(LIMIT, states.wait_for(|s| wanted(s))).await;
        if let Ok(found) = found {
            return found.unwrap().clone();
        }
        let now = self.now();
        let tasks: Vec<_> = now
            .tasks
            .iter()
            .map(|t| (&t.title, t.status, &t.error, t.pr_number))
            .collect();
        panic!(
            "waited in vain for: {what}\ntasks: {tasks:?}\nattention: {:?}\nlive: {:?}",
            now.attention, now.live
        );
    }

    pub async fn until_task(&self, title: &str, status: TaskStatus) -> Task {
        let what = format!("{title} to be {status:?}");
        let fits = |t: &Task| t.title == title && t.status == status;
        let state = self.until(&what, |s| s.tasks.iter().any(fits)).await;
        state.tasks.iter().rfind(|t| fits(t)).unwrap().clone()
    }

    pub async fn until_attention(&self, kind: &str) -> Attention {
        let wanted = |s: &Snapshot| s.attention.iter().any(|a| a.body.kind() == kind);
        let state = self.until(kind, wanted).await;
        state
            .attention
            .iter()
            .find(|a| a.body.kind() == kind)
            .unwrap()
            .clone()
    }

    pub async fn until_reports(&self, count: usize) -> Vec<Report> {
        let what = format!("{count} reports");
        self.until(&what, |s| s.reports.len() >= count)
            .await
            .reports
            .clone()
    }

    /// The next turn that fits. Others are kept for later.
    pub async fn turn_where(&mut self, what: &str, fits: impl Fn(&Turn) -> bool) -> Turn {
        if let Some(at) = self.early.iter().position(&fits) {
            return self.early.remove(at);
        }
        let deadline = tokio::time::Instant::now() + LIMIT;
        loop {
            match tokio::time::timeout_at(deadline, self.turns.recv()).await {
                Ok(Some(turn)) if fits(&turn) => return turn,
                Ok(Some(turn)) => self.early.push(turn),
                Ok(None) => panic!("the engine is gone"),
                Err(_) => {
                    let early: Vec<_> = self.early.iter().map(|t| &t.prompt).collect();
                    let tasks = &self.now().tasks;
                    panic!("no turn came for: {what}\nothers: {early:#?}\ntasks: {tasks:#?}");
                }
            }
        }
    }

    pub async fn main_turn(&mut self) -> Turn {
        self.turn_where("the main agent", Turn::is_main).await
    }

    pub async fn task_turn(&mut self, title: &str) -> Turn {
        let engine = self.engine().clone();
        self.turn_where(title, |turn| {
            // A new task may not be in the published state yet.
            let now = engine.watch().borrow().clone();
            !turn.is_main()
                && (turn.prompt.starts_with(&format!("# {title}\n"))
                    || now
                        .tasks
                        .iter()
                        .any(|t| t.id == turn.task() && t.title == title))
        })
        .await
    }

    /// Nothing is under way and no turn was begun that the test did not see.
    pub async fn quiet(&mut self) {
        // The state is published every 50 ms at most.
        tokio::time::sleep(Duration::from_millis(100)).await;
        self.until("silence", |s| {
            s.live.values().all(|l| !l.busy) && s.running() == 0
        })
        .await;
        while let Ok(turn) = self.turns.try_recv() {
            self.early.push(turn);
        }
        let early: Vec<_> = self.early.iter().map(|t| &t.prompt).collect();
        assert!(early.is_empty(), "unexpected turns: {early:#?}");
    }

    /// What the main agent has not finished, as it is written down.
    fn kept(&self) -> String {
        let now = self.now();
        let session = now.main_session(&self.channel.id).unwrap();
        let key = format!("unfinished:{}", session.id);
        self.engine().setting(&key).unwrap_or_default()
    }

    /// Waits until a message is written down for the main agent.
    pub async fn until_kept(&self, text: &str) {
        eventually(text, || self.kept().contains(text)).await;
    }

    /// Waits until the main agent has nothing left to do after a restart.
    pub async fn until_done(&self) {
        eventually("the end of the turn", || self.kept().is_empty()).await;
    }

    pub async fn send(&self, text: &str) {
        self.send_with(text, vec![]).await;
    }

    pub async fn send_with(&self, text: &str, refs: Vec<RefSnapshot>) {
        self.send_all(text, refs, vec![]).await;
    }

    pub async fn send_all(&self, text: &str, refs: Vec<RefSnapshot>, images: Vec<NewImage>) {
        let (id, text) = (self.channel.id.clone(), text.to_string());
        let sent = self.run(|e| async move { e.send_message(&id, &text, refs, images).await });
        sent.await.unwrap();
        self.until("a conversation", |s| {
            s.main_session(&self.channel.id).is_some()
        })
        .await;
    }

    pub async fn resolve(&self, item: &Attention, resolution: Resolution) -> anyhow::Result<()> {
        let id = item.id.clone();
        self.run(|e| async move { e.resolve(&id, resolution).await })
            .await?;
        self.until("the item to go", |s| {
            s.attention.iter().all(|a| a.id != item.id)
        })
        .await;
        Ok(())
    }

    /// The person writes to a task.
    pub async fn tell(&self, task: &Task, text: &str) -> anyhow::Result<()> {
        self.show(task, text, vec![]).await
    }

    /// The person writes to a task, with images.
    pub async fn show(&self, task: &Task, text: &str, images: Vec<NewImage>) -> anyhow::Result<()> {
        let (id, text) = (task.id.clone(), text.to_string());
        self.run(|e| async move { e.message_task(&id, &text, images).await })
            .await?;
        self.until("the task to go on", |s| {
            s.task(&task.id)
                .is_some_and(|t| t.status == TaskStatus::Running)
        })
        .await;
        Ok(())
    }

    pub async fn change_channel(&mut self, change: impl FnOnce(&mut Channel)) {
        change(&mut self.channel);
        let channel = self.channel.clone();
        // The app does this on its own thread, where no runtime is at hand.
        let engine = self.engine.as_ref().unwrap().1.clone();
        let change = std::thread::spawn(move || engine.update_channel(channel));
        change.join().unwrap().unwrap();
    }

    /// Has the main agent start one task and returns the task's first turn.
    pub async fn spawn(&mut self, title: &str) -> Turn {
        self.spawn_with(title, json!({})).await
    }

    pub async fn spawn_with(&mut self, title: &str, more: Value) -> Turn {
        self.send(&format!("please: {title}")).await;
        let main = self.main_turn().await;
        let mut args = json!({ "title": title, "prompt": format!("Do {title}.") });
        for (key, value) in more.as_object().unwrap() {
            args[key] = value.clone();
        }
        main.call("spawn_task", args).await.unwrap();
        main.end();
        self.task_turn(title).await
    }

    /// Lets the main agent report on what just ended.
    pub async fn report(&mut self) -> Turn {
        let main = self.main_turn().await;
        assert!(main.prompt.contains("tasks have ended"), "{}", main.prompt);
        let args = json!({ "title": "Outcome", "body": "It is done." });
        main.call("report", args).await.unwrap();
        main
    }

    /// Has a task change a file and hand in, up to its pull request.
    pub async fn finish(&self, turn: Turn, file: &str) -> Task {
        turn.write(file, "new\n");
        turn.submit(&format!("Changed {file}.")).await.unwrap();
        let id = turn.task();
        turn.end();
        let opened = |t: &Task| t.id == id && t.status == TaskStatus::Review;
        let state = self.until("a pull request", |s| {
            s.tasks.iter().any(|t| opened(t) && t.pr_number.is_some())
        });
        state.await.task(&id).unwrap().clone()
    }

    /// Has the engine look at GitHub now.
    pub fn sync(&self) {
        self.engine().sync_now();
    }

    /// Has the engine look at GitHub all the time from now on.
    pub fn keep_syncing(&self) {
        let engine = Arc::downgrade(self.engine());
        tokio::spawn(async move {
            while let Some(engine) = engine.upgrade() {
                engine.sync_now();
                drop(engine);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });
    }

    pub fn log(&self, task: &str) -> Vec<Event> {
        let entries = self.engine().task_log(task).unwrap();
        entries.into_iter().map(|e| e.event).collect()
    }

    pub fn conversation(&self) -> Vec<Event> {
        let entries = self.engine().conversation(&self.channel.id).unwrap();
        entries.into_iter().map(|e| e.event).collect()
    }

    pub fn alive(&self) -> usize {
        self.agents.alive.load(Ordering::SeqCst)
    }

    pub fn branches(&self) -> Vec<String> {
        let all = git(
            &self.repo,
            &["branch", "--list", "saihai/*", "--format=%(refname:short)"],
        );
        all.lines().map(str::to_string).collect()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if let Some((runtime, engine)) = self.engine.take() {
            drop(engine);
            runtime.shutdown_background();
        }
    }
}

pub fn placeholder() -> Channel {
    Channel {
        id: String::new(),
        name: String::new(),
        repo_path: PathBuf::new(),
        repo_slug: None,
        base_branch: String::new(),
        main_agent: AgentKind::Claude,
        task_agent: AgentKind::Codex,
        main_model: None,
        main_effort: None,
        task_model: None,
        max_agents: 3,
        plan_approval: PlanApproval::Multiple,
        permissions: Permissions::Auto,
        auto_pr: true,
        created_at: 0,
    }
}

async fn start(
    dir: &Path,
    hub: &Option<Hub>,
    agents: &Arc<Agents>,
    launcher: Option<Arc<Agents>>,
) -> ((Runtime, Arc<Engine>), UnboundedReceiver<Turn>) {
    let (sender, turns) = unbounded_channel();
    *agents.turns.lock() = Some(sender);
    let options = EngineOptions {
        home: dir.canonicalize().unwrap().join("home"),
        launcher: launcher.map(|agents| agents as Arc<dyn Launcher>),
        paused: false,
        github: hub
            .as_ref()
            .map(|hub| (hub.url.clone(), "test-token".to_string())),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let engine = runtime
        .spawn(Engine::start(options))
        .await
        .unwrap()
        .unwrap();
    ((runtime, engine), turns)
}

pub fn has_text(events: &[Event], part: &str) -> bool {
    events.iter().any(|event| match event {
        Event::Human { text, .. }
        | Event::Brief { text }
        | Event::Agent { text }
        | Event::Notice { text }
        | Event::Error { text } => text.contains(part),
        _ => false,
    })
}

/// For what the published state does not show.
pub async fn eventually(what: &str, holds: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + LIMIT;
    while !holds() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "waited in vain for: {what}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}
