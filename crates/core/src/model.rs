//! Plain data shared by the engine, the store and the UI.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Milliseconds since the Unix epoch.
pub type Millis = i64;

pub fn now() -> Millis {
    chrono::Utc::now().timestamp_millis()
}

/// Declares an enum stored as a short string, in SQLite and in JSON alike.
macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name { $($(#[$vmeta])* #[serde(rename = $text)] $variant),+ }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }
        }

        impl std::str::FromStr for $name {
            type Err = anyhow::Error;
            fn from_str(text: &str) -> anyhow::Result<Self> {
                match text {
                    $($text => Ok($name::$variant),)+
                    other => anyhow::bail!("unknown {}: {other}", stringify!($name)),
                }
            }
        }
    };
}

text_enum! {
    AgentKind { Claude => "claude", Codex => "codex" }
}

impl AgentKind {
    pub fn label(self) -> &'static str {
        match self {
            AgentKind::Claude => "Claude Code",
            AgentKind::Codex => "Codex",
        }
    }
}

text_enum! {
    /// When a plan needs a person before its tasks start.
    PlanApproval { Multiple => "multiple", Always => "always", Never => "never" }
}

impl PlanApproval {
    pub fn label(self) -> &'static str {
        match self {
            PlanApproval::Multiple => "2 or more tasks",
            PlanApproval::Always => "Every task",
            PlanApproval::Never => "Never",
        }
    }
}

text_enum! {
    /// How freely the coding agents of a channel work.
    #[derive(Default)]
    Permissions { #[default] Auto => "auto", Bypass => "bypass", Ask => "ask" }
}

impl Permissions {
    pub fn label(self) -> &'static str {
        match self {
            Permissions::Auto => "Auto",
            Permissions::Bypass => "Bypass",
            Permissions::Ask => "Ask me",
        }
    }
}

text_enum! {
    TaskStatus {
        Pending => "pending",
        Running => "running",
        Waiting => "waiting",
        Review => "review",
        Done => "done",
        Failed => "failed",
    }
}

impl TaskStatus {
    /// The task will not change again without a person or GitHub.
    pub fn is_settled(self) -> bool {
        matches!(
            self,
            TaskStatus::Review | TaskStatus::Done | TaskStatus::Failed
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            TaskStatus::Pending => "Queued",
            TaskStatus::Running => "Running",
            TaskStatus::Waiting => "Waiting for you",
            TaskStatus::Review => "Ready for review",
            TaskStatus::Done => "Done",
            TaskStatus::Failed => "Failed",
        }
    }
}

text_enum! {
    PlanStatus {
        Pending => "pending",
        Approved => "approved",
        ChangesRequested => "changes_requested",
    }
}

text_enum! {
    ItemKind { Issue => "issue", PullRequest => "pr" }
}

text_enum! {
    ItemState { Open => "open", Closed => "closed", Merged => "merged" }
}

text_enum! {
    /// Combined result of the checks on a pull request's head commit.
    CiState { None => "none", Running => "running", Passed => "passed", Failed => "failed" }
}

text_enum! {
    LinkRelation {
        /// The task was started from this issue or pull request.
        Source => "source",
        /// The task produced this pull request.
        Result => "result",
    }
}

/// One repository, with the one main agent that takes instructions for it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub repo_path: PathBuf,
    /// `owner/name` on GitHub, when the repository has such a remote.
    pub repo_slug: Option<String>,
    pub base_branch: String,
    pub main_agent: AgentKind,
    pub task_agent: AgentKind,
    pub main_model: Option<String>,
    /// How hard the main agent thinks. `None` leaves it to the agent.
    #[serde(default)]
    pub main_effort: Option<String>,
    pub task_model: Option<String>,
    pub max_agents: u32,
    pub plan_approval: PlanApproval,
    #[serde(default)]
    pub permissions: Permissions,
    /// Push finished branches and open pull requests without asking.
    pub auto_pr: bool,
    pub created_at: Millis,
}

/// One model, or one level of effort, that an agent offers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    pub value: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
}

/// The levels of effort of one model, lowest first. Empty when it has none.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Efforts {
    pub offers: Vec<Offer>,
    /// The one used when nobody chose.
    pub usual: String,
}

/// What an agent lets the person choose, as it said itself.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentOptions {
    pub models: Vec<Offer>,
    /// The model used when nobody chose.
    pub usual: String,
    /// By model, for those that were asked about.
    pub efforts: HashMap<String, Efforts>,
}

/// How much of its account's limits is used, as an agent said last.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Quota {
    /// The account as the agent names it, like "Claude Max".
    pub account: Option<String>,
    /// `None` when this agent cannot say. Empty when it named no limits, as
    /// with an API key.
    pub limits: Option<Vec<Limit>>,
    pub read_at: Millis,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    pub name: String,
    /// `None` when the agent did not say.
    pub used_percent: Option<f64>,
    pub resets_at: Option<Millis>,
    pub state: LimitState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitState {
    #[default]
    Fine,
    Warning,
    Exceeded,
}

/// What each agent can be told in each channel.
pub type Commands = HashMap<(String, AgentKind), Arc<Vec<SlashCommand>>>;

/// Something an agent does when a message starts with its name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SlashCommand {
    /// As it is written: `/compact`, or `$name` for a skill of Codex.
    pub name: String,
    pub description: String,
    /// What may follow the name.
    #[serde(default)]
    pub hint: String,
    /// It is a skill, and not a command of the agent itself.
    #[serde(default)]
    pub skill: bool,
}

impl SlashCommand {
    /// The app's own, for main agents: see a plan before anything starts,
    /// even for one task.
    pub fn plan() -> Self {
        Self {
            name: "/plan".into(),
            description: "See a plan before anything starts, even for one task".into(),
            hint: "<request>".into(),
            skill: false,
        }
    }
}

/// What stands after `/plan`, if a message starts with it.
pub fn plan_request(text: &str) -> Option<&str> {
    let rest = text.trim().strip_prefix("/plan")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// The first word of a message, if it could name a command.
pub fn command_word(text: &str) -> Option<&str> {
    let word = text.split_whitespace().next()?;
    word.starts_with(['/', '$']).then_some(word)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub channel_id: String,
    /// `None` for the channel's main agent.
    pub task_id: Option<String>,
    pub agent: AgentKind,
    /// The agent's own session id, used to resume it.
    pub agent_session_id: Option<String>,
    pub tokens_used: u64,
    pub context_size: u64,
    pub created_at: Millis,
}

/// What a coding agent hands back. The main agent sees this and nothing else.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskResult {
    pub summary: String,
    #[serde(default)]
    pub changed_files: Vec<String>,
    #[serde(default)]
    pub verification: String,
    #[serde(default)]
    pub open_points: Vec<String>,
    /// Problems it noticed outside the task and left alone.
    #[serde(default)]
    pub out_of_scope: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub channel_id: String,
    pub plan_id: Option<String>,
    pub title: String,
    pub prompt: String,
    pub status: TaskStatus,
    pub agent: AgentKind,
    pub read_only: bool,
    pub depends_on: Vec<String>,
    /// Paths the plan says this task will touch; overlapping tasks run in turn.
    pub files: Vec<String>,
    pub refs: Vec<RefSnapshot>,
    pub session_id: Option<String>,
    pub worktree: Option<PathBuf>,
    pub branch: Option<String>,
    pub base_commit: Option<String>,
    pub port: Option<u16>,
    pub result: Option<TaskResult>,
    pub pr_number: Option<u64>,
    /// Automatic repairs tried since a person last looked.
    pub fix_attempts: u32,
    pub additions: u64,
    pub deletions: u64,
    pub error: Option<String>,
    /// Whether the main agent has been told how this task ended.
    pub reported: bool,
    pub created_at: Millis,
    pub started_at: Option<Millis>,
    pub finished_at: Option<Millis>,
}

impl Task {
    pub fn is_active(&self) -> bool {
        matches!(
            self.status,
            TaskStatus::Pending | TaskStatus::Running | TaskStatus::Waiting
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub id: String,
    pub channel_id: String,
    pub title: String,
    pub summary: String,
    pub status: PlanStatus,
    pub created_at: Millis,
    pub decided_at: Option<Millis>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IssueDraft {
    pub title: String,
    #[serde(default)]
    pub body: String,
    /// Set once a person turned the draft into an issue.
    #[serde(default)]
    pub number: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub id: String,
    pub channel_id: String,
    pub title: String,
    pub body: String,
    pub task_ids: Vec<String>,
    /// Decisions the main agent wants from the person.
    pub decisions: Vec<String>,
    /// Problems found outside the tasks' scope.
    pub out_of_scope: Vec<IssueDraft>,
    pub created_at: Millis,
    pub read: bool,
}

/// An image attached to a message that is yet to be sent.
#[derive(Clone, Debug, PartialEq)]
pub struct NewImage {
    /// With its extension, by which the agents tell what it is.
    pub name: String,
    pub bytes: Vec<u8>,
}

/// An issue or pull request as it was when it was attached to a message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RefSnapshot {
    pub repo: String,
    pub number: u64,
    pub kind: ItemKind,
    pub state: ItemState,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub updated_at: Millis,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Label {
    pub name: String,
    /// Six hex digits, without `#`.
    pub color: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GithubItem {
    pub repo: String,
    pub number: u64,
    pub kind: ItemKind,
    pub state: ItemState,
    pub title: String,
    pub body: String,
    pub author: String,
    pub assignees: Vec<String>,
    pub labels: Vec<Label>,
    pub created_at: Millis,
    pub updated_at: Millis,
    pub draft: bool,
    pub ci: CiState,
}

impl GithubItem {
    pub fn snapshot(&self) -> RefSnapshot {
        RefSnapshot {
            repo: self.repo.clone(),
            number: self.number,
            kind: self.kind,
            state: self.state,
            title: self.title.clone(),
            body: self.body.clone(),
            labels: self.labels.iter().map(|l| l.name.clone()).collect(),
            updated_at: self.updated_at,
        }
    }
}

/// A pull request that closes an issue once it is merged.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PullLink {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub state: ItemState,
    pub draft: bool,
}

/// One entry of the person's notifications on GitHub.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    pub id: String,
    pub repo: String,
    /// `PullRequest`, `Issue`, `CheckSuite`, … as GitHub names them.
    pub subject: String,
    pub title: String,
    /// Of the issue or pull request it is about.
    pub number: Option<u64>,
    /// `mention`, `review_requested`, … as GitHub names them.
    pub reason: String,
    /// Where to read it in the browser.
    pub url: String,
    pub updated_at: Millis,
    pub unread: bool,
}

impl Notification {
    /// What it is about, when that is an issue or a pull request.
    pub fn kind(&self) -> Option<ItemKind> {
        match self.subject.as_str() {
            "PullRequest" => Some(ItemKind::PullRequest),
            "Issue" => Some(ItemKind::Issue),
            _ => None,
        }
    }
}

/// What GitHub wants the person to see, across all repositories.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GithubInbox {
    /// The latest first.
    pub notifications: Vec<Notification>,
    /// Open pull requests that wait for the person's review.
    pub review_requests: Vec<GithubItem>,
    /// Whether it was ever read. Until then nothing in it is news.
    pub read: bool,
    /// Why the last attempt to read it failed.
    #[serde(skip)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskLink {
    pub task_id: String,
    pub repo: String,
    pub number: u64,
    pub relation: LinkRelation,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileDiff {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
    /// Unified diff hunks, without the file header.
    pub patch: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub id: u64,
    pub name: String,
    pub state: CiState,
    pub seconds: Option<i64>,
    /// The lines that explain a failure.
    pub log: Option<String>,
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub id: String,
    pub author: String,
    /// The author can push to the repository.
    pub trusted: bool,
    pub body: String,
    /// `path:line` for a comment on the diff.
    pub place: Option<String>,
    pub created_at: Millis,
}

/// Where a text stands on GitHub.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Passage {
    pub repo: String,
    pub number: u64,
    /// The comment's id. `None` is what was written when it was opened.
    pub comment: Option<String>,
}

/// The text with the box at `marker` ticked or cleared. `None` if there is no
/// box at that place.
pub fn with_box(text: &str, marker: std::ops::Range<usize>, checked: bool) -> Option<String> {
    let there = text.get(marker.clone())?;
    let mark = if checked { "[x]" } else { "[ ]" };
    let known = there.len() == 3 && there.starts_with('[') && there.ends_with(']');
    known.then(|| format!("{}{mark}{}", &text[..marker.start], &text[marker.end..]))
}

/// Everything the pull request page shows beyond the list row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PullDetail {
    pub repo: String,
    pub number: u64,
    pub head_ref: String,
    pub head_sha: String,
    pub base_ref: String,
    pub additions: u64,
    pub deletions: u64,
    /// `None` while GitHub is still working it out.
    pub mergeable: Option<bool>,
    /// The base branch has commits this one must take in first.
    #[serde(default)]
    pub behind: bool,
    pub review: String,
    /// What reviewers said, the oldest first.
    #[serde(default)]
    pub reviews: Vec<Review>,
    /// People, and teams as `@name`, whose review is still waited for.
    #[serde(default)]
    pub requested: Vec<String>,
    pub files: Vec<FileDiff>,
    pub checks: Vec<Check>,
    pub comments: Vec<Comment>,
    pub synced_at: Millis,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Approved,
    ChangesRequested,
    Commented,
    /// Taken back by somebody who may do so.
    Dismissed,
    /// Asked for, and not given yet.
    Waiting,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Review {
    /// The same as the id of the comment that came with it, if one did.
    pub id: String,
    pub author: String,
    pub verdict: Verdict,
    pub created_at: Millis,
}

impl PullDetail {
    /// Everyone who reviewed or is asked to, with where they stand now.
    pub fn reviewers(&self, pull_author: &str) -> Vec<(&str, Verdict)> {
        let mut found: Vec<(&str, Verdict)> = Vec::new();
        for review in self.reviews.iter().filter(|r| r.author != pull_author) {
            match found.iter_mut().find(|(who, _)| *who == review.author) {
                // A later remark takes back neither a yes nor a no.
                Some(_) if review.verdict == Verdict::Commented => {}
                Some((_, verdict)) => *verdict = review.verdict,
                None => found.push((&review.author, review.verdict)),
            }
        }
        for who in &self.requested {
            match found.iter_mut().find(|(known, _)| known == who) {
                Some((_, verdict)) => *verdict = Verdict::Waiting,
                None => found.push((who, Verdict::Waiting)),
            }
        }
        found
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

/// Something that cannot go on without the person.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AttentionBody {
    Permission {
        title: String,
        detail: String,
        /// The command, or the paths, that need permission.
        subject: String,
        cwd: String,
        /// The agent-side request this answers. Dead after a restart.
        request_id: String,
    },
    Question {
        question: String,
        detail: String,
        choices: Vec<Choice>,
    },
    Plan {
        plan_id: String,
        title: String,
    },
    CiFailed {
        repo: String,
        number: u64,
        title: String,
        check: String,
        log: String,
    },
}

impl AttentionBody {
    pub fn kind(&self) -> &'static str {
        match self {
            AttentionBody::Permission { .. } => "permission",
            AttentionBody::Question { .. } => "question",
            AttentionBody::Plan { .. } => "plan",
            AttentionBody::CiFailed { .. } => "ci_failed",
        }
    }

    pub fn title(&self) -> String {
        match self {
            AttentionBody::Permission { subject, .. } => format!("Allow command: {subject}"),
            AttentionBody::Question { question, .. } => question.clone(),
            AttentionBody::Plan { title, .. } => format!("Approve plan: {title}"),
            AttentionBody::CiFailed { title, .. } => format!("CI failed twice: {title}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attention {
    pub id: String,
    pub channel_id: String,
    pub task_id: Option<String>,
    pub body: AttentionBody,
    pub created_at: Millis,
    pub resolved_at: Option<Millis>,
}

/// How a person settles an [`Attention`] item.
#[derive(Clone, Debug, PartialEq)]
pub enum Resolution {
    Allow,
    /// Allow this command, and commands like it, for the rest of the task.
    AllowForTask,
    /// Refuse, optionally saying what to do instead.
    Deny {
        instructions: String,
    },
    Answer(String),
    ApprovePlan,
    ChangePlan {
        instructions: String,
    },
    Retry {
        instructions: String,
    },
    StopTask,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolState {
    Running,
    Done,
    Failed,
}

/// One tool use, merged from every update the agent sent about it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolUse {
    pub id: String,
    pub title: String,
    /// `read`, `edit`, `execute`, … as ACP names them.
    pub kind: String,
    pub state: ToolState,
    pub detail: String,
    pub diffs: Vec<FileDiff>,
}

/// One entry in a session's log. The log only ever grows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// Written by the person.
    Human {
        text: String,
        refs: Vec<RefSnapshot>,
        /// Where the app keeps its copies.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<PathBuf>,
    },
    /// Written by the app or the main agent on the person's behalf.
    Brief {
        text: String,
    },
    Agent {
        text: String,
    },
    /// What went through the agent's mind, as far as it says so.
    Thought {
        text: String,
    },
    Tool(ToolUse),
    Plan {
        plan_id: String,
    },
    Report {
        report_id: String,
    },
    /// Something the app did that the reader should know about.
    Notice {
        text: String,
    },
    Error {
        text: String,
    },
    /// The agent stopped working on what it was last told, begun at this time.
    TurnEnded {
        began: Millis,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub seq: i64,
    pub at: Millis,
    pub event: Event,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RepoSync {
    pub synced_at: Option<Millis>,
    pub error: Option<String>,
}

/// What a running session is doing right now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Live {
    pub busy: bool,
    /// When it was given what it works on, or worked on last.
    pub began: Millis,
    pub activity: String,
    /// What the agent is writing at the moment, not in the log yet.
    pub partial: String,
    /// Bumped whenever the session's log grows.
    pub revision: u64,
}

impl Live {
    /// Since when the session has been at work, while it is.
    pub fn since(&self) -> Option<Millis> {
        self.busy.then_some(self.began)
    }
}

/// Which of the tools the app relies on were found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tools {
    pub checked: bool,
    pub git: bool,
    pub node: Option<String>,
    pub claude: Option<String>,
    pub codex: Option<String>,
    pub github: bool,
}

/// A consistent view of everything the UI lists. Cheap to clone.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub channels: Vec<Channel>,
    pub sessions: Vec<Session>,
    pub tasks: Vec<Task>,
    pub plans: Vec<Plan>,
    pub reports: Vec<Report>,
    pub attention: Vec<Attention>,
    pub links: Vec<TaskLink>,
    pub items: Arc<Vec<GithubItem>>,
    pub sync: HashMap<String, RepoSync>,
    /// GitHub is being read because the person asked for it.
    pub syncing: bool,
    pub live: HashMap<String, Live>,
    /// Pull requests by task that nothing is holding back any more.
    pub reviews: Vec<String>,
    pub github: Arc<GithubInbox>,
    pub options: HashMap<AgentKind, AgentOptions>,
    /// Limits belong to the account, so every channel shares them.
    pub quota: HashMap<AgentKind, Quota>,
    /// By channel and agent: skills belong to a repository.
    pub commands: Commands,
    pub tools: Tools,
    pub viewer: Option<String>,
}

impl Snapshot {
    pub fn channel(&self, id: &str) -> Option<&Channel> {
        self.channels.iter().find(|c| c.id == id)
    }

    pub fn task(&self, id: &str) -> Option<&Task> {
        self.tasks.iter().find(|t| t.id == id)
    }

    /// What an agent can be told with a `/` in a channel, once that is known.
    pub fn commands(&self, channel_id: &str, agent: AgentKind) -> Option<&Arc<Vec<SlashCommand>>> {
        self.commands.get(&(channel_id.to_string(), agent))
    }

    pub fn main_session(&self, channel_id: &str) -> Option<&Session> {
        self.sessions
            .iter()
            .rfind(|s| s.channel_id == channel_id && s.task_id.is_none())
    }

    /// Whether a channel is about this repository. Pull requests elsewhere are
    /// only read when somebody asks for a review.
    pub fn follows(&self, repo: &str) -> bool {
        let mut repos = self.channels.iter().map(|c| c.repo_slug.as_deref());
        repos.any(|known| known == Some(repo))
    }

    pub fn item(&self, repo: &str, number: u64) -> Option<&GithubItem> {
        self.items
            .iter()
            .find(|i| i.number == number && i.repo == repo)
    }

    /// The task working on an issue, or the one that opened a pull request.
    pub fn task_for(&self, repo: &str, number: u64) -> Option<&Task> {
        self.links
            .iter()
            .rev()
            .filter(|l| l.number == number && l.repo == repo)
            .find_map(|l| self.task(&l.task_id))
    }

    pub fn source_issue(&self, task_id: &str) -> Option<u64> {
        self.links
            .iter()
            .find(|l| l.task_id == task_id && l.relation == LinkRelation::Source)
            .map(|l| l.number)
    }

    pub fn running(&self) -> usize {
        self.tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Running)
            .count()
    }
}
