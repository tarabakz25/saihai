//! The life of a task: scheduled, worked on in a worktree, handed in,
//! published, repaired, merged and reported.

use super::sync::ci_key;
use super::worker::{Message, Order, Outcome};
use super::{Engine, new_id};
use crate::model::*;
use crate::{git, prompts};
use anyhow::{Context as _, Result, bail, ensure};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Repairs tried on a pull request before a person is asked.
pub(super) const FIX_LIMIT: u32 = 2;

/// Where the ports handed to tasks begin.
const FIRST_PORT: u16 = 4100;

/// What a plan says about one task.
pub(super) struct Draft {
    pub key: String,
    pub title: String,
    pub prompt: String,
    pub agent: Option<AgentKind>,
    pub depends_on: Vec<String>,
    pub files: Vec<String>,
    pub read_only: bool,
    pub issues: Vec<u64>,
}

/// Whether two tasks say they will change the same place.
fn overlap(a: &[String], b: &[String]) -> bool {
    let normal = |path: &str| {
        let path = path.trim();
        // Of a pattern, only the folders before it are certain.
        let certain = match path.find(['*', '?', '{']) {
            Some(at) => path[..at].rsplit_once('/').map_or("", |(dir, _)| dir),
            None => path,
        };
        let parts = Path::new(certain).components();
        parts
            .filter(|part| *part != Component::CurDir)
            .collect::<PathBuf>()
    };
    a.iter().any(|a| {
        let a = normal(a);
        b.iter().any(|b| {
            let b = normal(b);
            // An empty path is the whole repository.
            a.starts_with(&b) || b.starts_with(&a)
        })
    })
}

/// Fails when tasks wait for each other in a circle.
fn check_order(drafts: &[Draft]) -> Result<()> {
    let mut done: Vec<&str> = Vec::new();
    while done.len() < drafts.len() {
        let before = done.len();
        for draft in drafts {
            if !done.contains(&draft.key.as_str())
                && draft
                    .depends_on
                    .iter()
                    .all(|key| done.contains(&key.as_str()))
            {
                done.push(&draft.key);
            }
        }
        ensure!(
            done.len() > before,
            "the tasks depend on each other in a circle"
        );
    }
    Ok(())
}

impl Engine {
    // ---- Planning ----

    /// Records a plan with its tasks. Nothing starts until it is approved.
    pub(super) fn create_plan(
        &self,
        channel: &Channel,
        title: &str,
        summary: &str,
        mut drafts: Vec<Draft>,
        approved: bool,
    ) -> Result<(Plan, Vec<Task>)> {
        ensure!(!drafts.is_empty(), "a plan needs at least one task");
        ensure!(drafts.len() <= 30, "that is too many tasks for one plan");
        for (index, draft) in drafts.iter().enumerate() {
            ensure!(!draft.title.trim().is_empty(), "every task needs a title");
            ensure!(!draft.prompt.trim().is_empty(), "every task needs a prompt");
            ensure!(
                drafts[..index].iter().all(|other| other.key != draft.key),
                "the key {} is used twice",
                draft.key
            );
            for key in &draft.depends_on {
                ensure!(
                    drafts.iter().any(|other| &other.key == key),
                    "there is no task with the key {key}"
                );
            }
        }
        check_order(&drafts)?;
        // Tasks that touch the same files run in the order they were written.
        for index in 1..drafts.len() {
            for earlier in 0..index {
                let (key, clash) = {
                    let (a, b) = (&drafts[earlier], &drafts[index]);
                    (
                        a.key.clone(),
                        !a.read_only && !b.read_only && overlap(&a.files, &b.files),
                    )
                };
                if !clash || drafts[index].depends_on.contains(&key) {
                    continue;
                }
                drafts[index].depends_on.push(key);
                if check_order(&drafts).is_err() {
                    drafts[index].depends_on.pop();
                }
            }
        }

        let plan = Plan {
            id: new_id(),
            channel_id: channel.id.clone(),
            title: title.trim().to_string(),
            summary: summary.trim().to_string(),
            status: if approved {
                PlanStatus::Approved
            } else {
                PlanStatus::Pending
            },
            created_at: now(),
            decided_at: approved.then(now),
        };
        self.store.save_plan(&plan)?;
        let ids: HashMap<String, String> =
            drafts.iter().map(|d| (d.key.clone(), new_id())).collect();
        let mut tasks = Vec::new();
        for draft in drafts {
            let mut refs = Vec::new();
            for number in &draft.issues {
                let Some(repo) = &channel.repo_slug else {
                    break;
                };
                let Some(item) = self.store.item(repo, *number)? else {
                    tracing::warn!(number, "the plan names an item that is not known");
                    continue;
                };
                refs.push(item.snapshot());
            }
            let task = Task {
                id: ids[&draft.key].clone(),
                channel_id: channel.id.clone(),
                plan_id: Some(plan.id.clone()),
                title: draft.title.trim().to_string(),
                prompt: draft.prompt.trim().to_string(),
                status: TaskStatus::Pending,
                agent: draft.agent.unwrap_or(channel.task_agent),
                read_only: draft.read_only,
                depends_on: draft
                    .depends_on
                    .iter()
                    .map(|key| ids[key].clone())
                    .collect(),
                files: draft.files,
                refs,
                session_id: None,
                worktree: None,
                branch: None,
                base_commit: None,
                port: None,
                result: None,
                pr_number: None,
                fix_attempts: 0,
                additions: 0,
                deletions: 0,
                error: None,
                reported: false,
                created_at: now(),
                started_at: None,
                finished_at: None,
            };
            self.store.save_task(&task)?;
            for item in &task.refs {
                self.store.link(&TaskLink {
                    task_id: task.id.clone(),
                    repo: item.repo.clone(),
                    number: item.number,
                    relation: LinkRelation::Source,
                })?;
            }
            tasks.push(task);
        }
        if !approved {
            self.ask(
                &channel.id,
                None,
                AttentionBody::Plan {
                    plan_id: plan.id.clone(),
                    title: plan.title.clone(),
                },
            )?;
        }
        self.data_changed();
        Ok((plan, tasks))
    }

    // ---- Scheduling ----

    /// Starts what can start and, once nothing moves any more, has the main
    /// agent report. Called whenever a task may have changed.
    pub(super) async fn settle(&self, channel_id: &str) {
        let _guard = self.deciding.lock().await;
        if let Err(error) = self
            .start_ready(channel_id)
            .and_then(|()| self.report_settled(channel_id))
        {
            tracing::error!(%error, channel_id, "could not decide what comes next");
        }
        self.data_changed();
    }

    fn start_ready(&self, channel_id: &str) -> Result<()> {
        let Ok(channel) = self.store.channel(channel_id) else {
            return Ok(());
        };
        let plans = self.store.plans()?;
        let approved = |task: &Task| {
            task.plan_id.as_ref().is_none_or(|id| {
                plans
                    .iter()
                    .any(|p| &p.id == id && p.status == PlanStatus::Approved)
            })
        };
        loop {
            let tasks = self.store.channel_tasks(channel_id)?;
            let state = |id: &String| tasks.iter().find(|t| &t.id == id).map(|t| t.status);
            let mut waiting = tasks
                .iter()
                .filter(|t| t.status == TaskStatus::Pending && approved(t));

            // A failure is passed on first, however full the channel is.
            if let Some(task) = waiting.clone().find(|t| {
                t.depends_on
                    .iter()
                    .any(|id| state(id).is_none_or(|s| s == TaskStatus::Failed))
            }) {
                self.store.update_task(&task.id, |t| {
                    t.status = TaskStatus::Failed;
                    t.error = Some("A task this one depends on failed".into());
                    t.finished_at = Some(now());
                })?;
                continue;
            }

            let running = tasks
                .iter()
                .filter(|t| t.status == TaskStatus::Running)
                .count();
            if running >= channel.max_agents as usize {
                return Ok(());
            }
            let next = waiting.find(|task| {
                let ready = task
                    .depends_on
                    .iter()
                    .all(|id| matches!(state(id), Some(TaskStatus::Review | TaskStatus::Done)));
                let clash = || {
                    tasks.iter().any(|other| {
                        matches!(other.status, TaskStatus::Running | TaskStatus::Waiting)
                            && !other.read_only
                            && overlap(&other.files, &task.files)
                    })
                };
                ready && (task.read_only || !clash())
            });
            let Some(task) = next else { return Ok(()) };

            let session = Session {
                id: new_id(),
                channel_id: channel_id.to_string(),
                task_id: Some(task.id.clone()),
                agent: task.agent,
                agent_session_id: None,
                tokens_used: 0,
                context_size: 0,
                created_at: now(),
            };
            self.store.save_session(&session)?;
            let port = free_port(&self.store.tasks()?);
            self.store.update_task(&task.id, |t| {
                t.status = TaskStatus::Running;
                t.session_id = Some(session.id.clone());
                t.started_at = Some(now());
                t.port = Some(port);
            })?;
            let id = task.id.clone();
            self.spawn(|engine| async move {
                let started = engine.start_task(&id).await;
                if let Err(error) = started {
                    engine.fail(&id, &format!("{error:#}")).await;
                }
            });
        }
    }

    async fn start_task(&self, id: &str) -> Result<()> {
        let built_on = self.prepare_worktree(id).await?;
        let mut references = Vec::new();
        for item in &self.store.task(id)?.refs {
            references.push(self.full_reference(item).await);
        }
        // Instructions given up to here are part of the prompt.
        let _guard = self.deciding.lock().await;
        let task = self.store.task(id)?;
        if task.status != TaskStatus::Running {
            // Stopped while the worktree was being made.
            return Ok(());
        }
        let session = task.session_id.clone().context("the task has no agent")?;
        self.log(
            &session,
            &Event::Brief {
                text: task.prompt.clone(),
            },
        );
        let brief = prompts::task_brief(&task, &references, &built_on);
        let message = Message {
            opening: true,
            ..Message::new(brief)
        };
        self.order(&session, Order::Prompt(message));
        Ok(())
    }

    /// The whole text of an item, or what is known of it when GitHub cannot
    /// be reached.
    async fn full_reference(&self, item: &RefSnapshot) -> String {
        let Ok(github) = self.github() else {
            return prompts::full_reference(item, &[], None);
        };
        if item.kind == ItemKind::PullRequest
            && let Ok(detail) = github.pull(&item.repo, item.number).await
        {
            return prompts::full_reference(item, &detail.comments, Some(&detail));
        }
        let comments = github
            .issue_comments(&item.repo, item.number)
            .await
            .unwrap_or_default();
        prompts::full_reference(item, &comments, None)
    }

    /// The unmerged task whose branch this one is built on.
    pub(super) fn unmerged_parent<'a>(&self, task: &Task, tasks: &'a [Task]) -> Option<&'a Task> {
        task.depends_on
            .iter()
            .filter_map(|id| tasks.iter().find(|t| &t.id == id))
            .find(|t| {
                t.branch.is_some() && t.status != TaskStatus::Done && t.status != TaskStatus::Failed
            })
    }

    /// Makes sure the task has a worktree. Returns the unmerged tasks whose
    /// work it already contains.
    async fn prepare_worktree(&self, id: &str) -> Result<Vec<String>> {
        let lock = self.task_lock(id);
        let _guard = lock.lock().await;
        let task = self.store.task(id)?;
        if task.worktree.as_ref().is_some_and(|path| path.exists()) {
            return Ok(vec![]);
        }
        let channel = self.store.channel(&task.channel_id)?;
        let repo = &channel.repo_path;
        ensure!(
            repo.is_dir(),
            "the repository is no longer at {}",
            repo.display()
        );
        let base = git::base_commit(repo, &channel.base_branch, merges_here(&channel)).await?;

        let path = self.worktree_path(&task);
        if path.exists() {
            git::remove_worktree(repo, &path, None).await?;
        }
        // A reopened task gets a branch of its own: the old one may be merged.
        let round = self
            .setting(&format!("round:{id}"))
            .and_then(|r| r.parse::<u32>().ok())
            .unwrap_or(0)
            + 1;
        let suffix = if round > 1 {
            format!("-{round}")
        } else {
            String::new()
        };
        let title = git::slug(&task.title);
        let title = if title.is_empty() {
            title
        } else {
            format!("-{title}")
        };
        let branch = format!("saihai/{}{title}{suffix}", task.id);
        // Counted first: a branch made just before a crash is not made twice.
        self.set_setting(&format!("round:{id}"), &round.to_string());
        git::add_worktree(repo, &path, &branch, &base).await?;

        let mut built_on = Vec::new();
        let tasks = self.store.channel_tasks(&channel.id)?;
        for parent in task
            .depends_on
            .iter()
            .filter_map(|id| tasks.iter().find(|t| &t.id == id))
        {
            // One that is being reworked still counts with what it handed in.
            let Some(parent_branch) = parent
                .branch
                .as_ref()
                .filter(|_| !matches!(parent.status, TaskStatus::Done | TaskStatus::Failed))
            else {
                continue;
            };
            if !git::merge_into_worktree(&path, parent_branch).await? {
                git::remove_worktree(repo, &path, Some(&branch)).await?;
                bail!(
                    "the branches this task builds on conflict with each other; merge one of them first"
                );
            }
            built_on.push(parent.title.clone());
        }
        let start = git::head(&path).await?;
        let saved = self.store.update_task(id, |t| {
            t.worktree = Some(path.clone());
            t.branch = Some(branch.clone());
            t.base_commit = Some(start);
        });
        if let Err(error) = saved {
            // Its channel was removed in the meantime.
            git::remove_worktree(repo, &path, Some(&branch)).await?;
            return Err(error);
        }
        self.data_changed();
        Ok(built_on)
    }

    pub(super) fn task_lock(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.task_locks
            .lock()
            .entry(id.to_string())
            .or_default()
            .clone()
    }

    // ---- Instructions along the way ----

    /// Gives a task's agent something to do, reopening the task if needed.
    /// `event` is what the log shows, `text` what the agent reads.
    pub(super) async fn instruct(&self, id: &str, event: Event, text: &str) -> Result<()> {
        let task = {
            let _guard = self.deciding.lock().await;
            let task = self.store.task(id)?;
            let briefed = match &task.session_id {
                Some(session) => self.store.has_entries(session)?,
                None => false,
            };
            if !briefed {
                ensure!(
                    task.status == TaskStatus::Pending || task.session_id.is_some(),
                    "that task never started; ask for a new one"
                );
                self.store.update_task(id, |t| {
                    t.prompt.push_str("\n\n");
                    t.prompt.push_str(text);
                    if t.status == TaskStatus::Failed {
                        t.status = TaskStatus::Pending;
                        t.error = None;
                        t.finished_at = None;
                        t.reported = false;
                    }
                })?;
            }
            briefed.then_some(task)
        };
        let Some(task) = task else {
            let channel_id = self.store.task(id)?.channel_id;
            self.settle(&channel_id).await;
            return Ok(());
        };
        let session = task.session_id.clone().context("the task has no agent")?;

        let on_the_way = self.announce(id);
        self.drop_attention(id, &["permission", "question", "ci_failed"]);
        let fresh = task.worktree.as_ref().is_none_or(|path| !path.exists());
        let port = if fresh {
            let mut others = self.store.tasks()?;
            others.retain(|t| t.id != id);
            Some(free_port(&others))
        } else {
            task.port
        };
        let closed = self.pull_is_closed(&task)?;
        self.store.update_task(id, |t| {
            t.status = TaskStatus::Running;
            t.error = None;
            t.finished_at = None;
            t.port = port;
            if fresh || closed {
                t.pr_number = None;
            }
            // What was asked for is reported on; repairs of the app's own
            // accord are not.
            if matches!(event, Event::Human { .. } | Event::Brief { .. }) {
                t.reported = false;
            }
            if matches!(event, Event::Human { .. }) {
                t.fix_attempts = 0;
            }
        })?;
        self.data_changed();
        self.log(&session, &event);
        if let Err(error) = self.prepare_worktree(id).await {
            self.fail(id, &format!("{error:#}")).await;
            return Err(error);
        }
        if self.store.task(id)?.status != TaskStatus::Running {
            // Stopped while the worktree was being made.
            return Ok(());
        }
        self.set_setting(&format!("nudged:{id}"), "");
        let agent = self.store.session(&session)?.agent;
        let human = matches!(event, Event::Human { .. });
        let message = Message {
            interrupt: true,
            command: human && self.is_command(&task.channel_id, agent, text),
            number: on_the_way.number,
            ..Message::new(text)
        };
        self.order(&session, Order::Prompt(message));
        Ok(())
    }

    fn pull_is_closed(&self, task: &Task) -> Result<bool> {
        let repo = self.store.channel(&task.channel_id)?.repo_slug;
        let (Some(repo), Some(number)) = (repo, task.pr_number) else {
            return Ok(false);
        };
        let item = self.store.item(&repo, number)?;
        Ok(item.is_some_and(|item| item.state != ItemState::Open))
    }

    /// Stops a task for good. Its worktree stays until it is discarded.
    pub async fn stop_task(&self, id: &str) -> Result<()> {
        let mut stopped = false;
        let task = self.store.update_task(id, |t| {
            if t.is_active() {
                stopped = true;
                t.status = TaskStatus::Failed;
                t.error = Some("Stopped by you".into());
                t.finished_at = Some(now());
                // The person knows; no report is owed for this one.
                t.reported = true;
            }
        })?;
        ensure!(stopped, "that task is not running");
        self.drop_attention(id, &["permission", "question", "ci_failed"]);
        if let Some(session) = &task.session_id {
            self.order(session, Order::Stop);
        }
        self.note(
            &task.channel_id,
            format!("The person stopped task {} ({}).", task.id, task.title),
        );
        self.settle(&task.channel_id).await;
        Ok(())
    }

    /// Throws away a finished task's worktree and local branch.
    pub async fn discard_task(&self, id: &str) -> Result<()> {
        let task = self.store.task(id)?;
        ensure!(!task.is_active(), "stop the task first");
        if let Some(session) = &task.session_id {
            self.close(session);
        }
        self.remove_worktree(id).await?;
        self.store.update_task(id, |t| {
            if t.status == TaskStatus::Review {
                t.status = TaskStatus::Failed;
                t.error = Some("Discarded by you".into());
                t.reported = true;
            }
        })?;
        self.settle(&task.channel_id).await;
        Ok(())
    }

    async fn remove_worktree(&self, id: &str) -> Result<()> {
        let lock = self.task_lock(id);
        let _guard = lock.lock().await;
        let task = self.store.task(id)?;
        ensure!(!task.is_active(), "the task is at work again");
        let channel = self.store.channel(&task.channel_id)?;
        if let Some(path) = &task.worktree {
            git::remove_worktree(&channel.repo_path, path, task.branch.as_deref()).await?;
        }
        self.store.update_task(id, |t| {
            t.worktree = None;
            t.branch = None;
        })?;
        Ok(())
    }

    /// Commits what the worktree holds and tells whether the branch then has
    /// something that `known`, or the base branch, does not.
    async fn has_unmerged_work(
        &self,
        channel: &Channel,
        task: &Task,
        known: Option<&str>,
    ) -> Result<bool> {
        let Some(path) = task.worktree.as_ref().filter(|path| path.exists()) else {
            return Ok(false);
        };
        if task.read_only {
            return Ok(false);
        }
        git::save_work(path).await?;
        let head = git::head(path).await?;
        let base = format!("refs/heads/{}", channel.base_branch);
        for merged in [known, Some(&base)].into_iter().flatten() {
            if head == merged || git::is_ancestor(path, &head, merged).await {
                return Ok(false);
            }
        }
        match &task.base_commit {
            Some(base) => git::has_commits_since(path, base).await,
            None => Ok(true),
        }
    }

    /// Removes the worktree of a task whose channel is gone.
    pub(super) async fn abandon(&self, channel: &Channel, task: &Task) -> Result<()> {
        let lock = self.task_lock(&task.id);
        let _guard = lock.lock().await;
        let path = self.worktree_path(task);
        if !path.exists() {
            return Ok(());
        }
        let task = Task {
            worktree: Some(path.clone()),
            ..task.clone()
        };
        // The branch stays when it holds work that is nowhere else.
        let keep = self.has_unmerged_work(channel, &task, None).await?;
        let branch = task.branch.as_deref().filter(|_| !keep);
        git::remove_worktree(&channel.repo_path, &path, branch).await
    }

    // ---- Endings ----

    pub(super) fn main_turn_ended(&self, session: &Session) -> Result<()> {
        // The person gets a report even if the main agent forgot it.
        let owed = self.owed_report(&session.channel_id);
        if !owed.is_empty() {
            self.report_without_main(session, &owed)?;
        }
        Ok(())
    }

    /// `given` counts the instructions the turn that ended could know of.
    pub(super) async fn task_turn_ended(
        &self,
        session: &Session,
        id: &str,
        outcome: Outcome,
        given: u64,
    ) -> Result<()> {
        let task = self.store.task(id)?;
        let asked = self
            .store
            .open_attention()?
            .iter()
            .any(|item| item.task_id.as_deref() == Some(id));
        match task.status {
            TaskStatus::Running => {}
            // The turn ended with a request for permission open, so there is
            // nothing left to wait for.
            TaskStatus::Waiting if !asked => {
                self.store
                    .update_task(id, |t| t.status = TaskStatus::Running)?;
            }
            _ => return Ok(()),
        }
        let nudged = format!("nudged:{id}");
        match outcome {
            Outcome::Stopped => {}
            Outcome::Failed(reason) => {
                if self.given(id).count == given {
                    self.fail(id, &reason).await;
                }
            }
            Outcome::Ended if self.setting(&nudged).is_none_or(|v| v.is_empty()) => {
                self.set_setting(&nudged, "1");
                self.order(&session.id, Order::Prompt(Message::new(prompts::NUDGE)));
            }
            Outcome::Ended => {
                // It will not say so itself: take its last words as the result.
                let entries = self.store.entries(&session.id)?;
                let last = entries.iter().rev().find_map(|entry| match &entry.event {
                    Event::Agent { text } => Some(text.clone()),
                    _ => None,
                });
                let result = TaskResult {
                    summary: last.unwrap_or_else(|| "The agent ended without a summary.".into()),
                    open_points: vec![
                        "The agent did not hand in a result; check the change closely.".into(),
                    ],
                    ..Default::default()
                };
                let handed_in = self.hand_in(id, given, result, None).await;
                if let Err(error) = handed_in
                    && self.given(id).count == given
                {
                    self.fail(id, &format!("{error:#}")).await;
                }
            }
        }
        Ok(())
    }

    /// Ends an unfinished task. One that was stopped or merged stays that way.
    pub(super) async fn fail(&self, id: &str, reason: &str) {
        let Ok(task) = self.store.update_task(id, |t| {
            if t.is_active() || t.status == TaskStatus::Review {
                t.status = TaskStatus::Failed;
                t.error = Some(reason.to_string());
                t.finished_at = Some(now());
            }
        }) else {
            return;
        };
        self.drop_attention(id, &["permission", "question", "ci_failed"]);
        self.settle(&task.channel_id).await;
    }

    /// Takes a task's result: commits the change and moves the task on. An
    /// error goes back to the agent, which can fix a failing commit hook.
    /// `given` counts the instructions the result can answer to.
    pub(super) async fn hand_in(
        &self,
        id: &str,
        given: u64,
        mut result: TaskResult,
        message: Option<String>,
    ) -> Result<()> {
        let lock = self.task_lock(id);
        let guard = lock.lock().await;
        let task = self.store.task(id)?;
        ensure!(
            task.status == TaskStatus::Running,
            "this task is not running"
        );
        let mut changes = false;
        let mut size = (0, 0);
        if let (Some(worktree), Some(base), false) =
            (&task.worktree, &task.base_commit, task.read_only)
        {
            let message = message
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| task.title.clone());
            git::commit_all(worktree, message.trim())
                .await
                .context("the change could not be committed")?;
            changes = git::has_commits_since(worktree, base).await?;
            let files = git::diff(worktree, base).await?;
            size = files
                .iter()
                .fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions));
            // What Git says changed counts, not what the agent says.
            result.changed_files = files.into_iter().map(|f| f.path).collect();
        }
        // Until it is published it is neither reported nor up for review.
        self.publishing.lock().insert(id.to_string());
        let mut taken = false;
        let saved = self.store.update_task(id, |t| {
            // A commit hook can take minutes; a lot can happen meanwhile.
            if t.status != TaskStatus::Running || self.given(id).count != given {
                return;
            }
            taken = true;
            t.result = Some(result);
            t.additions = size.0;
            t.deletions = size.1;
            t.error = None;
            t.finished_at = Some(now());
            t.status = if changes {
                TaskStatus::Review
            } else {
                TaskStatus::Done
            };
        });
        drop(guard);
        if saved.is_err() || !taken {
            self.publishing.lock().remove(id);
            saved?;
            bail!(
                "the person stopped this task or sent new instructions; this result was not taken"
            );
        }
        self.data_changed();
        let id = id.to_string();
        self.spawn(|engine| async move {
            if changes {
                engine.publish_if_wanted(&id).await;
            } else if let Err(error) = engine.remove_worktree(&id).await {
                tracing::warn!(%error, "could not remove a worktree");
            }
            engine.publishing.lock().remove(&id);
            engine.settle(&task.channel_id).await;
        });
        Ok(())
    }

    async fn publish_if_wanted(&self, id: &str) {
        let Ok(task) = self.store.task(id) else {
            return;
        };
        let Ok(channel) = self.store.channel(&task.channel_id) else {
            return;
        };
        if channel.repo_slug.is_none() || (!channel.auto_pr && task.pr_number.is_none()) {
            return;
        }
        if let Err(error) = self.publish_task(id).await {
            tracing::warn!(%error, id, "could not publish a task");
            let what = task.pr_number.map_or("open", |_| "update");
            let _ = self.store.update_task(id, |t| {
                t.error = Some(format!("Could not {what} the pull request: {error:#}"));
            });
        }
    }

    /// Pushes a task's branch and opens its pull request, or updates it.
    pub async fn publish_task(&self, id: &str) -> Result<()> {
        let lock = self.task_lock(id);
        let _guard = lock.lock().await;
        let task = self.store.task(id)?;
        let channel = self.store.channel(&task.channel_id)?;
        let repo = channel
            .repo_slug
            .context("this channel's repository is not on GitHub")?;
        let github = self.github()?;
        let worktree = task.worktree.as_ref().context("the task has no worktree")?;
        let branch = task.branch.as_ref().context("the task has no branch")?;
        let head = git::head(worktree).await?;
        git::push(worktree, branch).await?;
        let number = match task.pr_number {
            Some(number) => {
                let before = self.store.pull_detail(&repo, number)?;
                if before.is_some_and(|detail| detail.head_sha == head) {
                    // Nothing new, so the failure of these checks was not
                    // dealt with and counts again.
                    self.store.forget(&ci_key(&repo, number, &head))?;
                }
                // What is known of the old commit must not pass for this one.
                if let Err(error) = github.pull(&repo, number).await {
                    tracing::warn!(%error, number, "could not read a pull request");
                }
                number
            }
            None => {
                let tasks = self.store.channel_tasks(&channel.id)?;
                // A pull request on top of another shows only its own change.
                let parent = self
                    .unmerged_parent(&task, &tasks)
                    .filter(|p| p.pr_number.is_some());
                let base = parent
                    .and_then(|p| p.branch.clone())
                    .unwrap_or(channel.base_branch);
                let issues: Vec<u64> = task
                    .refs
                    .iter()
                    .filter(|r| r.kind == ItemKind::Issue && r.repo == repo)
                    .map(|r| r.number)
                    .collect();
                let body = prompts::pull_body(&task, &issues);
                let number = github
                    .create_pull(&repo, branch, &base, &task.title, &body)
                    .await?;
                self.store.link(&TaskLink {
                    task_id: task.id.clone(),
                    repo: repo.clone(),
                    number,
                    relation: LinkRelation::Result,
                })?;
                number
            }
        };
        self.store.update_task(id, |t| {
            t.pr_number = Some(number);
            t.error = None;
        })?;
        self.items_changed();
        self.sync_now.notify_one();
        Ok(())
    }

    /// Approves and merges a pull request, for the person who asked for it.
    pub async fn merge_pull(&self, repo: &str, number: u64) -> Result<()> {
        let github = self.github()?;
        let shown = self
            .store
            .pull_detail(repo, number)?
            .context("the pull request has not been read yet")?;
        let detail = github.pull(repo, number).await?;
        self.items_changed();
        ensure!(
            shown.head_sha == detail.head_sha,
            "new commits arrived since you looked; review them first"
        );
        ensure!(
            detail.mergeable != Some(false),
            "it conflicts with {}",
            detail.base_ref
        );
        ensure!(
            detail
                .checks
                .iter()
                .all(|c| !matches!(c.state, CiState::Failed | CiState::Running)),
            "its checks have not passed"
        );
        let task = self.store.tasks()?.into_iter().rfind(|t| {
            t.pr_number == Some(number)
                && self
                    .store
                    .channel(&t.channel_id)
                    .is_ok_and(|c| c.repo_slug.as_deref() == Some(repo))
        });
        if let Some(task) = &task {
            self.ensure_parent_merged(task)?;
        }
        let viewer = self.viewer.read().clone();
        let mine = self
            .store
            .item(repo, number)?
            .is_some_and(|item| viewer.as_deref() == Some(item.author.as_str()));
        github.merge(repo, number, &detail.head_sha, mine).await?;
        // It is merged now, whatever else goes wrong.
        if let Err(error) = github.fetch_item(repo, number).await {
            tracing::warn!(%error, number, "could not read a merged pull request");
        }
        self.items_changed();
        if let Some(task) = task {
            self.merged(&task.id, Some(&detail.head_sha)).await?;
        }
        Ok(())
    }

    fn ensure_parent_merged(&self, task: &Task) -> Result<()> {
        let tasks = self.store.channel_tasks(&task.channel_id)?;
        match self.unmerged_parent(task, &tasks) {
            Some(parent) => bail!("merge \"{}\" first; this builds on it", parent.title),
            None => Ok(()),
        }
    }

    /// Merges a task's branch into the base branch on this machine.
    pub async fn merge_task_locally(&self, id: &str) -> Result<()> {
        let task = self.store.task(id)?;
        ensure!(
            task.status == TaskStatus::Review,
            "that task is not ready to merge"
        );
        ensure!(task.pr_number.is_none(), "merge its pull request instead");
        ensure!(
            !self.publishing.lock().contains(id),
            "its pull request is being opened"
        );
        self.ensure_parent_merged(&task)?;
        let channel = self.store.channel(&task.channel_id)?;
        let branch = task.branch.context("the task has no branch")?;
        git::merge_locally(
            &channel.repo_path,
            &branch,
            &channel.base_branch,
            &task.title,
        )
        .await?;
        self.merged(id, None).await
    }

    /// Cleans up after a merge, wherever it was done. `commit` is the one that
    /// was merged, where GitHub did it.
    pub(super) async fn merged(&self, id: &str, commit: Option<&str>) -> Result<()> {
        let mut first = false;
        let task = self.store.update_task(id, |t| {
            first = t.status != TaskStatus::Done;
            t.status = TaskStatus::Done;
            t.error = None;
        })?;
        if !first {
            return Ok(());
        }
        if let Some(session) = &task.session_id {
            self.close(session);
        }
        self.drop_attention(id, &["permission", "question", "ci_failed"]);
        self.data_changed();
        for child in self.store.channel_tasks(&task.channel_id)? {
            if child.depends_on.contains(&task.id)
                && let Err(error) = self.move_onto_base(&child).await
            {
                tracing::warn!(%error, task = child.id, "could not move a task onto the merged base");
            }
        }
        if let Err(error) = self.retire(&task, commit).await {
            tracing::warn!(%error, "could not remove a worktree");
        }
        self.note(
            &task.channel_id,
            format!("Task {} ({}) was merged.", task.id, task.title),
        );
        self.settle(&task.channel_id).await;
        Ok(())
    }

    /// Removes a merged task's worktree, and its branch unless that holds work
    /// the merge did not include.
    async fn retire(&self, task: &Task, commit: Option<&str>) -> Result<()> {
        {
            let lock = self.task_lock(&task.id);
            let _guard = lock.lock().await;
            let channel = self.store.channel(&task.channel_id)?;
            if let (Some(branch), Some(session)) = (&task.branch, &task.session_id)
                && self.has_unmerged_work(&channel, task, commit).await?
            {
                let text = format!("Work that was not merged is kept on the branch {branch}.");
                self.log(session, &Event::Notice { text });
                self.store.update_task(&task.id, |t| t.branch = None)?;
            }
        }
        self.remove_worktree(&task.id).await
    }

    /// Points a pull request that was built on another one at the base branch.
    async fn move_onto_base(&self, task: &Task) -> Result<()> {
        let channel = self.store.channel(&task.channel_id)?;
        if matches!(
            task.status,
            TaskStatus::Review | TaskStatus::Running | TaskStatus::Waiting
        ) && let (Some(repo), Some(number)) = (&channel.repo_slug, task.pr_number)
            && let Err(error) = self
                .github()?
                .set_base(repo, number, &channel.base_branch)
                .await
        {
            tracing::warn!(%error, number, "could not change a pull request's base");
        }
        self.update_from_base(task, &channel.base_branch).await
    }

    /// Brings `target`, the branch a task is to be merged into, into the
    /// task's own. A conflict goes to the task's agent.
    pub(super) async fn update_from_base(&self, task: &Task, target: &str) -> Result<()> {
        let channel = self.store.channel(&task.channel_id)?;
        let clean = {
            let lock = self.task_lock(&task.id);
            let _guard = lock.lock().await;
            let task = self.store.task(&task.id)?;
            let Some(worktree) = task.worktree.filter(|path| path.exists()) else {
                return Ok(());
            };
            if task.status != TaskStatus::Review {
                // Its agent is changing the files right now.
                return Ok(());
            }
            let base = git::base_commit(&channel.repo_path, target, merges_here(&channel)).await?;
            let clean = git::merge_into_worktree(&worktree, &base).await?;
            self.store
                .update_task(&task.id, |t| t.base_commit = Some(base))?;
            clean
        };
        if clean {
            if task.pr_number.is_some() {
                self.publish_task(&task.id).await?;
            }
            return Ok(());
        }
        let event = Event::Notice {
            text: format!("{target} moved on and conflicts with this branch."),
        };
        self.instruct(&task.id, event, &prompts::conflict(target))
            .await
    }

    /// Publishes results that were handed in just before the app ended.
    pub(super) async fn publish_leftovers(&self) -> Result<()> {
        for task in self.store.tasks()? {
            let Some(worktree) = task.worktree.as_ref().filter(|path| path.exists()) else {
                continue;
            };
            if task.status != TaskStatus::Review || task.error.is_some() {
                continue;
            }
            if let (Some(number), Some(repo)) = (
                task.pr_number,
                self.store.channel(&task.channel_id)?.repo_slug,
            ) {
                let known = self.store.pull_detail(&repo, number)?;
                let head = git::head(worktree).await?;
                let pushed = match known {
                    Some(detail) => {
                        head == detail.head_sha
                            || git::is_ancestor(worktree, &head, &detail.head_sha).await
                    }
                    None => true,
                };
                if pushed {
                    continue;
                }
            }
            self.publish_if_wanted(&task.id).await;
            self.data_changed();
        }
        Ok(())
    }

    // ---- Reporting ----

    fn owed_report(&self, channel_id: &str) -> Vec<String> {
        self.setting(&format!("owed:{channel_id}"))
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    }

    fn report_settled(&self, channel_id: &str) -> Result<()> {
        let Ok(channel) = self.store.channel(channel_id) else {
            return Ok(());
        };
        let tasks = self.store.channel_tasks(channel_id)?;
        let publishing = self.publishing.lock().clone();
        if tasks
            .iter()
            .any(|t| t.status == TaskStatus::Running || publishing.contains(&t.id))
        {
            return Ok(());
        }
        let (settled, rest): (Vec<Task>, Vec<Task>) = tasks
            .into_iter()
            .filter(|t| !t.reported)
            .partition(|t| t.status.is_settled());
        if settled.is_empty() {
            return Ok(());
        }
        let waiting: Vec<Task> = rest
            .into_iter()
            .filter(|t| t.status == TaskStatus::Waiting)
            .collect();
        let (session, seed) = self.main_session(&channel)?;
        self.store
            .change_list(&format!("owed:{channel_id}"), |mut owed| {
                owed.extend(settled.iter().map(|t| t.id.clone()));
                owed
            })?;
        for task in &settled {
            self.store.update_task(&task.id, |t| t.reported = true)?;
        }
        self.tell_main(&session, seed, &prompts::results(&settled, &waiting));
        Ok(())
    }

    /// Records a report and clears what was owed.
    pub(super) fn save_report(
        &self,
        session: &Session,
        title: &str,
        body: &str,
        decisions: Vec<String>,
        out_of_scope: Vec<IssueDraft>,
    ) -> Result<()> {
        let channel_id = &session.channel_id;
        let task_ids = self
            .store
            .change_list(&format!("owed:{channel_id}"), |_| vec![])?;
        let report = Report {
            id: new_id(),
            channel_id: channel_id.clone(),
            title: title.trim().to_string(),
            body: body.trim().to_string(),
            task_ids,
            decisions,
            out_of_scope,
            created_at: now(),
            read: false,
        };
        self.store.save_report(&report)?;
        self.log(
            &session.id,
            &Event::Report {
                report_id: report.id,
            },
        );
        self.data_changed();
        Ok(())
    }

    fn report_without_main(&self, session: &Session, task_ids: &[String]) -> Result<()> {
        let tasks: Vec<Task> = task_ids
            .iter()
            .filter_map(|id| self.store.task(id).ok())
            .collect();
        let failed = tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Failed)
            .count();
        let title = match (tasks.as_slice(), failed) {
            ([task], 0) => task.title.clone(),
            ([task], _) => format!("Failed: {}", task.title),
            (_, 0) => format!("{} tasks finished", tasks.len()),
            (_, failed) => format!("{} tasks ended, {failed} failed", tasks.len()),
        };
        let mut body = Vec::new();
        let mut drafts = Vec::new();
        for task in &tasks {
            let text = match (&task.error, &task.result) {
                (Some(error), _) if task.status == TaskStatus::Failed => error.clone(),
                (_, Some(result)) => result.summary.clone(),
                _ => task.status.label().to_string(),
            };
            body.push(if tasks.len() == 1 {
                text
            } else {
                format!("**{}**\n\n{text}", task.title)
            });
            for title in task.result.iter().flat_map(|r| &r.out_of_scope) {
                drafts.push(IssueDraft {
                    title: title.clone(),
                    body: String::new(),
                    number: None,
                });
            }
        }
        self.save_report(session, &title, &body.join("\n\n"), vec![], drafts)
    }

    // ---- After a restart ----

    /// Picks up what was under way when the app last ended.
    pub(super) async fn recover(&self) -> Result<()> {
        let mut asked = Vec::new();
        for item in self.store.open_attention()? {
            let settled = match &item.body {
                // Requests for permission died with the agents that made them.
                AttentionBody::Permission { .. } => true,
                AttentionBody::Plan { plan_id, .. } => {
                    self.store.plan(plan_id)?.status != PlanStatus::Pending
                }
                _ => false,
            };
            if settled {
                self.close_attention(&item)?;
            } else {
                asked.extend(item.task_id);
            }
        }
        for task in self.store.tasks()? {
            let waits = task.status == TaskStatus::Waiting && asked.contains(&task.id);
            if waits || !matches!(task.status, TaskStatus::Running | TaskStatus::Waiting) {
                continue;
            }
            let ready = task.worktree.as_ref().is_some_and(|path| path.exists());
            match &task.session_id {
                Some(session) if ready && self.store.has_entries(session)? => {
                    self.store
                        .update_task(&task.id, |t| t.status = TaskStatus::Running)?;
                    self.log(
                        session,
                        &Event::Notice {
                            text: "Continuing after a restart.".into(),
                        },
                    );
                    self.pick_up(session, true);
                }
                _ => {
                    self.store
                        .update_task(&task.id, |t| t.status = TaskStatus::Pending)?;
                }
            }
        }
        for channel in self.store.channels()? {
            let session = self
                .store
                .sessions()?
                .into_iter()
                .rfind(|s| s.channel_id == channel.id && s.task_id.is_none());
            if let Some(session) = session {
                self.pick_up(&session.id, false);
            }
            self.settle_soon(channel.id);
        }
        self.data_changed();
        Ok(())
    }

    /// Gives an agent what it had not finished. `always` has it continue even
    /// if nothing was written down.
    fn pick_up(&self, session_id: &str, always: bool) {
        let unfinished = self.unfinished(session_id);
        let mut messages = unfinished.messages.into_iter().peekable();
        let opening = !unfinished.begun && messages.peek().is_some_and(|m| m.opening);
        let mut texts = Vec::new();
        if unfinished.begun || (always && messages.peek().is_none()) {
            messages.next();
            texts.push(prompts::RESTARTED.to_string());
        }
        texts.extend(messages.map(|m| m.text));
        if texts.is_empty() {
            return;
        }
        let message = Message {
            opening,
            ..Message::new(texts.join("\n\n"))
        };
        self.order(session_id, Order::Prompt(message));
    }
}

/// Whether finished work reaches the base branch on this machine, and not
/// through GitHub.
fn merges_here(channel: &Channel) -> bool {
    channel.repo_slug.is_none() || !channel.auto_pr
}

/// `tasks` are those of every channel: ports belong to the machine.
fn free_port(tasks: &[Task]) -> u16 {
    (0..500)
        .map(|n| FIRST_PORT + n * 10)
        .find(|port| {
            !tasks
                .iter()
                .any(|t| t.port == Some(*port) && (t.is_active() || t.worktree.is_some()))
                && std::net::TcpListener::bind(("127.0.0.1", *port)).is_ok()
        })
        .unwrap_or(FIRST_PORT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn finds_overlapping_files() {
        assert!(overlap(&paths(&["src/a.rs"]), &paths(&["./src"])));
        assert!(overlap(&paths(&["src/**/*.rs"]), &paths(&["src/ui/x.rs"])));
        assert!(!overlap(
            &paths(&["src/a.rs"]),
            &paths(&["src/ab.rs", "docs"])
        ));
        assert!(!overlap(&[], &paths(&["src"])));
        assert!(overlap(&paths(&["src/a*.rs"]), &paths(&["src/ab.rs"])));
        assert!(overlap(&paths(&["."]), &paths(&["src/ab.rs"])));
        assert!(!overlap(&paths(&["app/[id]"]), &paths(&["app/[name]"])));
    }
}
