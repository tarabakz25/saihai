//! Keeping the copy of GitHub fresh, and acting on what changed there.

use super::Engine;
use super::tasks::FIX_LIMIT;
use crate::github::seen_key;
use crate::model::*;
use crate::prompts;
use anyhow::Result;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// How often pull requests of unfinished tasks are read.
const ACTIVE: Duration = Duration::from_secs(30);
/// How often the lists of a repository on screen are read.
const VISIBLE: Duration = Duration::from_secs(60);
/// The same for one that is not.
const HIDDEN: Duration = Duration::from_secs(5 * 60);
/// How often GitHub allows asking for notifications.
const INBOX: Duration = Duration::from_secs(60);

/// Marks the failed checks of one commit as dealt with.
pub(super) fn ci_key(repo: &str, number: u64, sha: &str) -> String {
    format!("ci:{repo}#{number}:{sha}")
}

impl Engine {
    pub(super) async fn sync_forever(self: Arc<Self>) {
        let mut lists: HashMap<String, Instant> = HashMap::new();
        let mut pulls: HashMap<String, Instant> = HashMap::new();
        let mut inbox: Option<Instant> = None;
        loop {
            if self.sync_all.load(Ordering::Relaxed) {
                self.syncing.store(true, Ordering::Relaxed);
                self.sync_all.store(false, Ordering::Relaxed);
                lists.clear();
                pulls.clear();
                inbox = None;
                if self.github.read().is_none() {
                    self.connect_github().await;
                }
            }
            if let Err(error) = self.sync_due(&mut lists, &mut pulls).await {
                tracing::error!(%error, "could not sync");
            }
            if inbox.is_none_or(|at| at.elapsed() >= INBOX)
                && let Ok(github) = self.github()
            {
                inbox = Some(Instant::now());
                self.sync_inbox(&github).await;
            }
            if self.syncing.swap(false, Ordering::Relaxed) {
                self.changed.notify_one();
            }
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(5)) => {}
                () = self.sync_now.notified() => {}
            }
        }
    }

    async fn sync_due(
        &self,
        lists: &mut HashMap<String, Instant>,
        pulls: &mut HashMap<String, Instant>,
    ) -> Result<()> {
        let Ok(github) = self.github() else {
            return Ok(());
        };
        let due =
            |last: Option<&Instant>, every: Duration| last.is_none_or(|at| at.elapsed() >= every);
        let channels = self.store.channels()?;

        for repo in channels.iter().filter_map(|c| c.repo_slug.as_ref()) {
            let every = if self.visible.lock().contains(repo) {
                VISIBLE
            } else {
                HIDDEN
            };
            if !due(lists.get(repo), every) {
                continue;
            }
            lists.insert(repo.clone(), Instant::now());
            let result = github.sync(repo).await;
            {
                let mut sync = self.sync.lock();
                let state = sync.entry(repo.clone()).or_default();
                match &result {
                    Ok(_) => {
                        *state = RepoSync {
                            synced_at: Some(now()),
                            error: None,
                        }
                    }
                    Err(error) => state.error = Some(format!("{error:#}")),
                }
            }
            match result {
                Ok(changed) if !changed.is_empty() => self.items_changed(),
                Ok(_) => self.changed.notify_one(),
                Err(error) => {
                    tracing::warn!(%error, repo, "could not sync a repository");
                    self.changed.notify_one();
                }
            }
        }

        for task in self.store.tasks()? {
            let Some(number) = task.pr_number else {
                continue;
            };
            if !matches!(
                task.status,
                TaskStatus::Review | TaskStatus::Running | TaskStatus::Waiting
            ) {
                continue;
            }
            let Some(repo) = channels
                .iter()
                .find(|c| c.id == task.channel_id)
                .and_then(|c| c.repo_slug.clone())
            else {
                continue;
            };
            if !due(pulls.get(&task.id), ACTIVE) {
                continue;
            }
            pulls.insert(task.id.clone(), Instant::now());
            match github.pull(&repo, number).await {
                Ok(detail) => {
                    self.items_changed();
                    if let Err(error) = self.follow_pull(&task.id, &detail).await {
                        tracing::warn!(%error, task = task.id, "could not act on a pull request");
                    }
                }
                Err(error) => tracing::warn!(%error, number, "could not read a pull request"),
            }
        }
        Ok(())
    }

    /// Reacts to the state of a task's pull request.
    async fn follow_pull(&self, task_id: &str, detail: &PullDetail) -> Result<()> {
        let task = self.store.task(task_id)?;
        let state = self
            .store
            .item(&detail.repo, detail.number)?
            .map(|item| item.state);
        match state {
            Some(ItemState::Merged) => return self.merged(task_id, Some(&detail.head_sha)).await,
            Some(ItemState::Closed) => {
                if let Some(session) = &task.session_id {
                    self.close(session);
                }
                self.fail(task_id, "The pull request was closed without merging")
                    .await;
                return Ok(());
            }
            _ => {}
        }
        let failed = detail.checks.iter().find(|c| c.state == CiState::Failed);
        let running = detail.checks.iter().any(|c| c.state == CiState::Running);
        if task.status == TaskStatus::Waiting && failed.is_none() && !running {
            // Fixed by somebody else, or by running the checks again.
            let open = self.store.open_attention()?;
            let about_ci = |item: &&Attention| {
                item.task_id.as_deref() == Some(task_id) && item.body.kind() == "ci_failed"
            };
            if let Some(item) = open.iter().find(about_ci) {
                self.close_attention(item)?;
                self.store.update_task(task_id, |t| {
                    t.fix_attempts = 0;
                    if t.status == TaskStatus::Waiting {
                        t.status = TaskStatus::Review;
                    }
                })?;
                self.data_changed();
                return Ok(());
            }
        }
        // While the agent is at work, or a person is asked, the pull request
        // is about to change anyway.
        if task.status != TaskStatus::Review {
            return Ok(());
        }

        let mut news = Vec::new();
        for comment in &detail.comments {
            if self
                .store
                .first_time(&seen_key(&detail.repo, detail.number, comment))?
                && comment.trusted
            {
                news.push(comment.clone());
            }
        }
        if !news.is_empty() {
            self.store.update_task(task_id, |t| t.fix_attempts = 0)?;
            let text = if news.len() == 1 {
                format!("{} commented on #{}.", news[0].author, detail.number)
            } else {
                format!("{} new comments on #{}.", news.len(), detail.number)
            };
            return self
                .instruct(
                    task_id,
                    Event::Notice { text },
                    &prompts::review_comments(&news),
                )
                .await;
        }

        if detail.mergeable == Some(false) {
            let key = format!(
                "conflict:{}#{}:{}",
                detail.repo, detail.number, detail.head_sha
            );
            if self.store.first_time(&key)? {
                let updated = self.update_from_base(&task, &detail.base_ref).await;
                if updated.is_err() {
                    self.store.forget(&key)?;
                }
                return updated;
            }
            if task.error.is_none() {
                let text = format!("This still conflicts with {}", detail.base_ref);
                self.store.update_task(task_id, |t| t.error = Some(text))?;
                self.data_changed();
            }
            return Ok(());
        }

        let Some(failed) = failed else {
            return Ok(());
        };
        let key = ci_key(&detail.repo, detail.number, &detail.head_sha);
        if running || !self.store.first_time(&key)? {
            return Ok(());
        }
        if task.fix_attempts < FIX_LIMIT {
            let task = self.store.update_task(task_id, |t| t.fix_attempts += 1)?;
            let text = format!(
                "{} failed. Fixing it, attempt {} of {FIX_LIMIT}.",
                failed.name, task.fix_attempts
            );
            return self
                .instruct(
                    task_id,
                    Event::Notice { text },
                    &prompts::checks_failed(detail, ""),
                )
                .await;
        }
        self.store
            .update_task(task_id, |t| t.status = TaskStatus::Waiting)?;
        self.ask(
            &task.channel_id,
            Some(task_id),
            AttentionBody::CiFailed {
                repo: detail.repo.clone(),
                number: detail.number,
                title: task.title.clone(),
                check: failed.name.clone(),
                log: failed.log.clone().unwrap_or_default(),
            },
        )?;
        self.data_changed();
        Ok(())
    }
}
