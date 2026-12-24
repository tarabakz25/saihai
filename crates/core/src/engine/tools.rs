//! What agents can ask of the app, through its MCP server.

use super::Engine;
use super::tasks::Draft;
use crate::agent::clip;
use crate::mcp::{Caller, Tools};
use crate::model::*;
use crate::prompts;
use anyhow::{Context as _, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct TaskArgs {
    #[serde(default)]
    key: Option<String>,
    title: String,
    prompt: String,
    #[serde(default)]
    agent: Option<AgentKind>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    issues: Vec<u64>,
}

impl TaskArgs {
    fn draft(self, position: usize) -> Draft {
        Draft {
            key: self.key.unwrap_or_else(|| position.to_string()),
            title: self.title,
            prompt: self.prompt,
            agent: self.agent,
            depends_on: self.depends_on,
            files: self.files,
            read_only: self.read_only,
            issues: self.issues,
        }
    }
}

#[derive(Deserialize)]
struct PlanArgs {
    title: String,
    summary: String,
    tasks: Vec<TaskArgs>,
}

#[derive(Deserialize)]
struct MessageArgs {
    task_id: String,
    text: String,
}

#[derive(Deserialize, Default)]
struct GetArgs {
    #[serde(default)]
    task_id: Option<String>,
}

#[derive(Deserialize)]
struct SearchArgs {
    query: String,
    #[serde(default)]
    kind: Option<ItemKind>,
    #[serde(default)]
    state: Option<ItemState>,
}

#[derive(Deserialize)]
struct ReportArgs {
    title: String,
    body: String,
    #[serde(default)]
    decisions: Vec<String>,
    #[serde(default)]
    out_of_scope: Vec<IssueDraft>,
}

#[derive(Deserialize)]
struct AskArgs {
    question: String,
    #[serde(default)]
    detail: String,
    #[serde(default)]
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct SubmitArgs {
    #[serde(flatten)]
    result: TaskResult,
    #[serde(default)]
    commit_message: Option<String>,
}

fn read<T: serde::de::DeserializeOwned>(args: Value) -> Result<T> {
    let args = if args.is_null() {
        serde_json::json!({})
    } else {
        args
    };
    serde_json::from_value(args).context("the arguments do not fit")
}

#[async_trait::async_trait]
impl Tools for Engine {
    async fn call(&self, caller: &Caller, tool: &str, args: Value) -> Result<String> {
        let session = self.store.session(&caller.session_id)?;
        match (tool, session.task_id.clone()) {
            ("propose_plan", None) => self.propose_plan(&session, read(args)?).await,
            ("spawn_task", None) => self.spawn_task(&session, read(args)?).await,
            ("message_task", None) => {
                let args: MessageArgs = read(args)?;
                let task = self.task_in(&session, &args.task_id)?;
                ensure!(!args.text.trim().is_empty(), "the message is empty");
                self.instruct(
                    &task.id,
                    Event::Brief {
                        text: args.text.clone(),
                    },
                    &args.text,
                )
                .await?;
                Ok("Sent. The app tells you when the task ends.".into())
            }
            ("get_task", None) => {
                let args: GetArgs = read(args)?;
                Ok(match args.task_id.filter(|id| !id.is_empty()) {
                    Some(id) => prompts::task_details(&[self.task_in(&session, &id)?]),
                    None => prompts::task_details(&self.store.channel_tasks(&session.channel_id)?),
                })
            }
            ("search_github", None) => self.search_github(&session, read(args)?),
            ("report", None) => {
                let args: ReportArgs = read(args)?;
                ensure!(!args.title.trim().is_empty(), "the report needs a title");
                self.save_report(
                    &session,
                    &args.title,
                    &args.body,
                    args.decisions,
                    args.out_of_scope,
                )?;
                Ok("The person sees the report now. End your turn.".into())
            }
            ("ask_human", Some(id)) => {
                let args: AskArgs = read(args)?;
                ensure!(!args.question.trim().is_empty(), "the question is empty");
                let task = self.store.task(&id)?;
                ensure!(
                    task.status == TaskStatus::Running,
                    "this task is not running"
                );
                self.store
                    .update_task(&id, |t| t.status = TaskStatus::Waiting)?;
                self.ask(
                    &task.channel_id,
                    Some(&id),
                    AttentionBody::Question {
                        question: args.question,
                        detail: args.detail,
                        choices: args.choices,
                    },
                )?;
                self.settle_soon(task.channel_id);
                Ok("The person was asked. End your turn now; the answer arrives as the next message.".into())
            }
            ("submit_result", Some(id)) => {
                let args: SubmitArgs = read(args)?;
                ensure!(
                    !args.result.summary.trim().is_empty(),
                    "the summary is empty"
                );
                // Not the latest count: that instruction may still be on its way.
                let given = self.given(&id).read;
                self.hand_in(&id, given, args.result, args.commit_message)
                    .await?;
                Ok("Accepted. End your turn now.".into())
            }
            _ => bail!("that tool is not available here"),
        }
    }
}

impl Engine {
    pub(super) fn settle_soon(&self, channel_id: String) {
        self.spawn(|engine| async move { engine.settle(&channel_id).await });
    }

    fn task_in(&self, session: &Session, id: &str) -> Result<Task> {
        let task = self.store.task(id)?;
        ensure!(
            task.channel_id == session.channel_id,
            "there is no task {id}"
        );
        Ok(task)
    }

    fn wants_plan_first(&self, channel: &Channel) -> bool {
        channel.plan_approval == PlanApproval::Always
            || self
                .setting(&format!("plan_first:{}", channel.id))
                .is_some_and(|v| !v.is_empty())
    }

    /// Whether a task was started without approval since the person last wrote.
    fn has_spawned(&self, channel: &Channel) -> bool {
        self.setting(&format!("spawned:{}", channel.id))
            .is_some_and(|v| !v.is_empty())
    }

    /// Fetches the items a plan names, so that they can be attached.
    async fn fetch_named(&self, channel: &Channel, tasks: &[TaskArgs]) {
        let Some(repo) = &channel.repo_slug else {
            return;
        };
        for number in tasks.iter().flat_map(|t| &t.issues) {
            if let Err(error) = self.find_item(repo, *number).await {
                tracing::warn!(%error, number, "could not find an item a plan names");
            }
        }
    }

    async fn propose_plan(&self, session: &Session, args: PlanArgs) -> Result<String> {
        let channel = self.store.channel(&session.channel_id)?;
        self.fetch_named(&channel, &args.tasks).await;
        let _guard = self.deciding.lock().await;
        // One plan after another, each with one task, is still a plan of many.
        let single = args.tasks.len() == 1 && !self.has_spawned(&channel);
        let approved = !self.wants_plan_first(&channel)
            && (channel.plan_approval == PlanApproval::Never || single);
        let drafts = args
            .tasks
            .into_iter()
            .enumerate()
            .map(|(n, task)| task.draft(n + 1))
            .collect();
        let open: Vec<Attention> = self
            .store
            .open_attention()?
            .into_iter()
            .filter(|item| item.channel_id == channel.id && item.body.kind() == "plan")
            .collect();
        let (plan, tasks) =
            self.create_plan(&channel, &args.title, &args.summary, drafts, approved)?;
        // A new plan takes the place of one still waiting for approval.
        for item in open {
            if let AttentionBody::Plan { plan_id, .. } = &item.body {
                self.decide_plan(plan_id, PlanStatus::ChangesRequested)?;
                self.close_attention(&item)?;
            }
        }
        self.log(&session.id, &Event::Plan { plan_id: plan.id });
        let ids: Vec<String> = tasks
            .iter()
            .map(|t| format!("{} {}", t.id, t.title))
            .collect();
        if approved {
            self.set_setting(&format!("spawned:{}", channel.id), "1");
            self.settle_soon(channel.id);
            Ok(format!(
                "Started. The app tells you when the tasks end; end your turn now.\n{}",
                ids.join("\n")
            ))
        } else {
            Ok(format!(
                "The person sees the plan and has to approve it. The app then starts the tasks; end your turn now.\n{}",
                ids.join("\n")
            ))
        }
    }

    async fn spawn_task(&self, session: &Session, args: TaskArgs) -> Result<String> {
        let channel = self.store.channel(&session.channel_id)?;
        ensure!(
            !self.wants_plan_first(&channel),
            "the person wants to approve a plan first; use propose_plan"
        );
        self.fetch_named(&channel, std::slice::from_ref(&args))
            .await;
        let _guard = self.deciding.lock().await;
        if channel.plan_approval == PlanApproval::Multiple {
            ensure!(
                !self.has_spawned(&channel),
                "one task was already started for this request; use propose_plan for more than one"
            );
        }
        let title = args.title.clone();
        let (plan, tasks) = self.create_plan(&channel, &title, "", vec![args.draft(1)], true)?;
        self.set_setting(&format!("spawned:{}", channel.id), "1");
        self.log(&session.id, &Event::Plan { plan_id: plan.id });
        self.settle_soon(channel.id);
        Ok(format!(
            "Started task {}. The app tells you when it ends; end your turn now.",
            tasks[0].id
        ))
    }

    fn search_github(&self, session: &Session, args: SearchArgs) -> Result<String> {
        let channel = self.store.channel(&session.channel_id)?;
        let repo = channel
            .repo_slug
            .context("this channel's repository is not on GitHub")?;
        let items = self.store.items()?;
        let found = search(&items, &args.query, 20, |item| {
            item.repo == repo
                && args.kind.is_none_or(|kind| item.kind == kind)
                && args.state.is_none_or(|state| item.state == state)
        });
        if found.is_empty() {
            return Ok("Nothing found among the items the app has synced.".into());
        }
        let mut out = Vec::new();
        for item in found {
            let mut snapshot = item.snapshot();
            snapshot.body = clip(&snapshot.body, 400);
            out.push(prompts::reference(&snapshot, &self.item_note(&snapshot)?));
        }
        Ok(out.join("\n\n"))
    }
}

/// Finds items by number, title, label or person. Every word must match.
pub fn search<'a>(
    items: &'a [GithubItem],
    query: &str,
    limit: usize,
    wanted: impl Fn(&GithubItem) -> bool,
) -> Vec<&'a GithubItem> {
    let query = query.trim().trim_start_matches('#').to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let mut found: Vec<(u32, &GithubItem)> = items
        .iter()
        .filter(|item| wanted(item))
        .filter_map(|item| {
            let number = item.number.to_string();
            let title = item.title.to_lowercase();
            let mut score = if item.state == ItemState::Open { 0 } else { 8 };
            for word in &words {
                let labelled = || {
                    item.labels
                        .iter()
                        .any(|l| l.name.to_lowercase().contains(word))
                };
                let person = || {
                    item.author.to_lowercase().contains(word)
                        || item
                            .assignees
                            .iter()
                            .any(|a| a.to_lowercase().contains(word))
                };
                score += if number == *word {
                    0
                } else if number.starts_with(word) {
                    1
                } else if title.starts_with(word) {
                    2
                } else if title.contains(word) {
                    3
                } else if labelled() {
                    4
                } else if person() {
                    5
                } else {
                    return None;
                };
            }
            Some((score, item))
        })
        .collect();
    // Items arrive newest first, and the sort keeps that among equals.
    found.sort_by_key(|(score, _)| *score);
    found
        .into_iter()
        .take(limit)
        .map(|(_, item)| item)
        .collect()
}
