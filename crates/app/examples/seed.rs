//! Fills an empty data folder with sample data, to look at every screen
//! without running an agent:
//!
//! ```sh
//! cargo run -p saihai --example seed -- /tmp/saihai-demo
//! SAIHAI_PAUSED=1 SAIHAI_HOME=/tmp/saihai-demo cargo run -p saihai --features driver
//! ```

use anyhow::{Context as _, Result, ensure};
use saihai_core::model::*;
use saihai_core::store::Store;
use std::path::{Path, PathBuf};
use std::process::Command;

const MINUTE: Millis = 60_000;
const DAY: Millis = 24 * 60 * MINUTE;

fn repository(home: &Path, name: &str) -> Result<PathBuf> {
    let path = home.join("sample").join(name);
    std::fs::create_dir_all(path.join("src"))?;
    std::fs::write(path.join("src/lib.rs"), "pub mod sync;\n")?;
    let script = "git init -q -b main && git add -A && \
                  git -c user.name=sample -c user.email=sample@example.com commit -q -m 'First commit'";
    let status = Command::new("sh")
        .args(["-c", script])
        .current_dir(&path)
        .status()?;
    ensure!(status.success(), "could not make a sample repository");
    Ok(path)
}

struct Seed {
    store: Store,
    at: Millis,
}

impl Seed {
    fn channel(&self, home: &Path, id: &str, age: Millis) -> Result<Channel> {
        let channel = Channel {
            id: id.into(),
            name: id.into(),
            repo_path: repository(home, id)?,
            repo_slug: Some(format!("sample/{id}")),
            base_branch: "main".into(),
            main_agent: AgentKind::Claude,
            task_agent: AgentKind::Codex,
            main_model: None,
            main_effort: Some("high".into()),
            task_model: None,
            max_agents: 3,
            plan_approval: PlanApproval::Multiple,
            permissions: Permissions::Auto,
            auto_pr: true,
            created_at: self.at - age,
        };
        self.store.save_channel(&channel)?;
        self.session(&format!("main-{id}"), id, None, AgentKind::Claude)?;
        Ok(channel)
    }

    fn session(&self, id: &str, channel: &str, task: Option<&str>, agent: AgentKind) -> Result<()> {
        self.store.save_session(&Session {
            id: id.into(),
            channel_id: channel.into(),
            task_id: task.map(Into::into),
            agent,
            agent_session_id: None,
            tokens_used: 62_000,
            context_size: 200_000,
            created_at: self.at - 60 * MINUTE,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn task(
        &self,
        id: &str,
        channel: &str,
        plan: &str,
        title: &str,
        status: TaskStatus,
        agent: AgentKind,
        minutes: Millis,
        change: impl FnOnce(&mut Task),
    ) -> Result<Task> {
        let session = format!("session-{id}");
        self.session(&session, channel, Some(id), agent)?;
        let mut task = Task {
            id: id.into(),
            channel_id: channel.into(),
            plan_id: Some(plan.into()),
            title: title.into(),
            prompt: format!("{title}。既存のテストを通し、結果を報告してください。"),
            status,
            agent,
            read_only: false,
            depends_on: vec![],
            files: vec![],
            refs: vec![],
            session_id: Some(session.clone()),
            worktree: Some("/tmp/saihai-sample".into()),
            branch: Some(format!("saihai/{id}")),
            base_commit: None,
            port: Some(4100),
            result: None,
            pr_number: None,
            fix_attempts: 0,
            additions: 0,
            deletions: 0,
            error: None,
            reported: false,
            created_at: self.at - (minutes + 1) * MINUTE,
            started_at: Some(self.at - minutes * MINUTE),
            finished_at: None,
        };
        change(&mut task);
        self.store.save_task(&task)?;
        self.store.append(
            &session,
            &Event::Brief {
                text: task.prompt.clone(),
            },
        )?;
        Ok(task)
    }

    fn plan(&self, id: &str, channel: &str, title: &str, status: PlanStatus) -> Result<()> {
        self.store.save_plan(&Plan {
            id: id.into(),
            channel_id: channel.into(),
            title: title.into(),
            summary: "触るファイルが重ならないので、同時に進めます。".into(),
            status,
            created_at: self.at - 20 * MINUTE,
            decided_at: (status == PlanStatus::Approved).then_some(self.at - 19 * MINUTE),
        })
    }

    fn ask(
        &self,
        id: &str,
        channel: &str,
        task: Option<&str>,
        minutes: Millis,
        body: AttentionBody,
    ) -> Result<()> {
        self.store.save_attention(&Attention {
            id: id.into(),
            channel_id: channel.into(),
            task_id: task.map(Into::into),
            body,
            created_at: self.at - minutes * MINUTE,
            resolved_at: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn item(
        &self,
        repo: &str,
        number: u64,
        kind: ItemKind,
        state: ItemState,
        title: &str,
        labels: &[(&str, &str)],
        assignees: &[&str],
        days: Millis,
        ci: CiState,
    ) -> GithubItem {
        GithubItem {
            repo: repo.into(),
            number,
            kind,
            state,
            title: title.into(),
            body: format!(
                "## 背景\n\n{title}必要があります。\n\n- 手元で再現できる\n- 影響は `src/sync` に限られる\n"
            ),
            author: if number.is_multiple_of(3) {
                "sample-contributor"
            } else {
                "sample-owner"
            }
            .into(),
            assignees: assignees.iter().map(|a| a.to_string()).collect(),
            labels: labels
                .iter()
                .map(|(n, c)| Label {
                    name: n.to_string(),
                    color: c.to_string(),
                })
                .collect(),
            created_at: self.at - (days + 3) * DAY,
            updated_at: self.at - days * DAY - 12 * MINUTE,
            draft: false,
            ci,
        }
    }
}

fn tool(id: &str, title: &str, kind: &str, detail: &str, diffs: Vec<FileDiff>) -> Event {
    Event::Tool(ToolUse {
        id: id.into(),
        title: title.into(),
        kind: kind.into(),
        state: ToolState::Done,
        detail: detail.into(),
        diffs,
    })
}

fn sync_diff() -> FileDiff {
    FileDiff::between(
        "src/sync/mod.rs",
        "pub fn sync() {\n    fetch_all();\n    save();\n}\n",
        "pub async fn sync(client: &Client, repo: &str) -> Result<Changes> {\n    let res = client.issues(repo).since(last_sync).etag(etag).send().await?;\n    if res.status() == StatusCode::NOT_MODIFIED {\n        return Ok(Changes::none());\n    }\n    save(res).await\n}\n",
    )
}

/// What GitHub wants the person to see.
fn fill_github_inbox(seed: &Seed) -> Result<()> {
    let entry = |id: &str, repo: &str, subject: &str, number, title: &str, reason: &str, age| {
        let place = match (subject, number) {
            ("PullRequest", Some(number)) => format!("pull/{number}"),
            (_, Some(number)) => format!("issues/{number}"),
            _ => "actions".into(),
        };
        Notification {
            id: id.into(),
            repo: repo.into(),
            subject: subject.into(),
            title: title.into(),
            number,
            reason: reason.into(),
            url: format!("https://github.com/{repo}/{place}"),
            updated_at: seed.at - age * MINUTE,
            unread: age < 600,
        }
    };
    let mut request = seed.item(
        "sample/design-system",
        204,
        ItemKind::PullRequest,
        ItemState::Open,
        "ボタンの余白をトークンにそろえる",
        &[("enhancement", "89b4fa")],
        &[],
        0,
        CiState::Passed,
    );
    request.author = "sample-contributor".into();
    let inbox = GithubInbox {
        notifications: vec![
            entry(
                "1",
                "sample/design-system",
                "PullRequest",
                Some(204),
                "ボタンの余白をトークンにそろえる",
                "review_requested",
                9,
            ),
            entry(
                "2",
                "sample/agent-app",
                "Issue",
                Some(42),
                "GitHubとの差分同期を実装する",
                "mention",
                42,
            ),
            entry(
                "3",
                "sample/cli-tools",
                "CheckSuite",
                None,
                "CI workflow run failed for main branch",
                "ci_activity",
                130,
            ),
            entry(
                "4",
                "sample/web-dashboard",
                "Issue",
                Some(88),
                "一覧の検索が遅い",
                "assign",
                1500,
            ),
        ],
        review_requests: vec![request],
        read: true,
        error: None,
    };
    let json = serde_json::to_string(&inbox)?;
    seed.store.set_setting("github_inbox", &json)
}

/// Models as an agent offers them, which it is not asked for here.
fn fill_options(store: &Store) -> Result<()> {
    let offer = |value: &str, name: &str, description: &str| Offer {
        value: value.into(),
        name: name.into(),
        description: description.into(),
    };
    let levels = ["Default", "Low", "Medium", "High", "Xhigh", "Max"];
    let efforts = Efforts {
        offers: levels
            .map(|name| offer(&name.to_lowercase(), name, ""))
            .into(),
        usual: "default".into(),
    };
    let models = vec![
        offer("default", "Default (recommended)", "Opus 5.6"),
        offer("opus", "Opus 5.6", ""),
        offer("fable", "Fable 5.2", ""),
        offer("sonnet", "Sonnet 5.6", ""),
        offer("haiku", "Haiku 5.5", ""),
    ];
    let options = |models: Vec<Offer>, efforts: Efforts, usual: &str| AgentOptions {
        efforts: models
            .iter()
            .map(|model| (model.value.clone(), efforts.clone()))
            .collect(),
        models,
        usual: usual.into(),
    };
    let claude = options(models, efforts, "default");
    store.set_setting("options:claude", &serde_json::to_string(&claude)?)?;
    let efforts = Efforts {
        offers: ["Low", "Medium", "High", "Xhigh"]
            .map(|name| offer(&name.to_lowercase(), name, ""))
            .into(),
        usual: "medium".into(),
    };
    let models = vec![
        offer("codex-large", "Codex Large", ""),
        offer("codex-small", "Codex Small", ""),
    ];
    let codex = options(models, efforts, "codex-large");
    store.set_setting("options:codex", &serde_json::to_string(&codex)?)
}

/// What the agents said last about the limits of their accounts.
fn fill_quota(store: &Store, at: Millis) -> Result<()> {
    let limit = |name: &str, used, resets_in: Option<Millis>, state| Limit {
        name: name.into(),
        used_percent: used,
        resets_at: resets_in.map(|time| at + time),
        state,
    };
    let quota = |account: &str, limits| Quota {
        account: Some(account.into()),
        limits: Some(limits),
        read_at: at - 2 * MINUTE,
    };
    let claude = vec![
        limit(
            "5-hour limit",
            Some(14.),
            Some(200 * MINUTE),
            LimitState::Fine,
        ),
        limit(
            "Weekly limit",
            Some(91.),
            Some(2 * DAY),
            LimitState::Warning,
        ),
        limit(
            "Fable weekly",
            Some(100.),
            Some(2 * DAY),
            LimitState::Exceeded,
        ),
    ];
    let claude = quota("Claude Max", claude);
    store.set_setting("quota:claude", &serde_json::to_string(&claude)?)?;
    let codex = vec![
        limit("5h limit", Some(0.4), Some(90 * MINUTE), LimitState::Fine),
        limit("Weekly limit", None, None, LimitState::Fine),
    ];
    let codex = quota("ChatGPT Plus", codex);
    store.set_setting("quota:codex", &serde_json::to_string(&codex)?)
}

/// What can be told an agent with a `/`.
fn fill_commands(store: &Store, channel: &str) -> Result<()> {
    let command = |name: &str, description: &str, hint: &str, skill: bool| SlashCommand {
        name: name.into(),
        description: description.into(),
        hint: hint.into(),
        skill,
    };
    let claude = [
        command(
            "/compact",
            "Summarize the conversation to free up context",
            "<instructions>",
            false,
        ),
        command("/context", "Show what fills the context", "", false),
        command("/usage", "Show what was used of the plan", "", false),
        command("/init", "Write a CLAUDE.md for this repository", "", false),
        command("/review", "Review a pull request", "<number>", false),
        command(
            "/create-issue",
            "issueを、拾った人が再調査なしで着手できる形で書く",
            "",
            true,
        ),
        command(
            "/write-pr-description",
            "何がどう変わるのかが数秒で伝わるPRの本文を書く",
            "",
            true,
        ),
        command(
            "/design:ux-copy",
            "Write or review the words of an interface",
            "",
            true,
        ),
        command(
            "/design:accessibility-review",
            "Check contrast, keyboard use and target sizes",
            "",
            true,
        ),
        command(
            "/web-perf",
            "Measure how fast a page loads and responds",
            "<url>",
            true,
        ),
        command(
            "/release-notes",
            "Collect what changed since the last release",
            "",
            true,
        ),
    ];
    let codex = [
        command(
            "/compact",
            "Summarize the conversation to free up context",
            "",
            false,
        ),
        command("/review", "Review the uncommitted changes", "", false),
        command(
            "$create-issue",
            "issueを、拾った人が再調査なしで着手できる形で書く",
            "",
            true,
        ),
    ];
    store.set_setting(
        &format!("commands:claude:{channel}"),
        &serde_json::to_string(&claude)?,
    )?;
    store.set_setting(
        &format!("commands:codex:{channel}"),
        &serde_json::to_string(&codex)?,
    )
}

fn main() -> Result<()> {
    let home: PathBuf = std::env::args_os()
        .nth(1)
        .context("name a folder to fill")?
        .into();
    let database = home.join("saihai.db");
    ensure!(!database.exists(), "{} already holds data", home.display());
    let seed = Seed {
        store: Store::open(&database)?,
        at: now(),
    };
    let store = &seed.store;
    let at = seed.at;

    let app = seed.channel(&home, "agent-app", 9 * DAY)?;
    seed.channel(&home, "web-dashboard", 8 * DAY)?;
    seed.channel(&home, "cli-tools", 7 * DAY)?;

    // ---- GitHub ----
    let (feature, bug, docs) = (
        ("enhancement", "89b4fa"),
        ("bug", "f38ba8"),
        ("docs", "94e2d5"),
    );
    let issue = |n, title: &str, labels: &[(&str, &str)], who: &[&str], days| {
        seed.item(
            "sample/agent-app",
            n,
            ItemKind::Issue,
            ItemState::Open,
            title,
            labels,
            who,
            days,
            CiState::None,
        )
    };
    let mut items = vec![
        issue(
            42,
            "GitHubとの差分同期を実装する",
            &[feature],
            &["sample-owner"],
            0,
        ),
        issue(
            45,
            "#候補を番号とラベルで絞り込む",
            &[feature],
            &["sample-owner"],
            0,
        ),
        issue(48, "報告カードにテスト結果を出す", &[feature, docs], &[], 1),
        issue(51, "オフライン時に最終同期の時刻を出す", &[feature], &[], 2),
        issue(
            52,
            "issueを複数選んでチャンネルに渡す",
            &[feature],
            &["sample-owner"],
            2,
        ),
        issue(54, "閉じたissueを検索時に取得する", &[feature], &[], 3),
        issue(57, "貼り付け時に改行が1つ消える", &[bug], &[], 4),
    ];
    items.push(seed.item(
        "sample/web-dashboard",
        88,
        ItemKind::Issue,
        ItemState::Open,
        "一覧の検索が遅い",
        &[bug],
        &["sample-owner"],
        1,
        CiState::None,
    ));
    items.push(seed.item(
        "sample/web-dashboard",
        90,
        ItemKind::Issue,
        ItemState::Closed,
        "表の右端が切れる",
        &[bug],
        &[],
        6,
        CiState::None,
    ));
    items.push(seed.item(
        "sample/cli-tools",
        12,
        ItemKind::Issue,
        ItemState::Open,
        "macOSのCIが不安定",
        &[bug],
        &[],
        5,
        CiState::None,
    ));
    let pull = |repo: &str, n, state, title: &str, days, ci| {
        seed.item(
            repo,
            n,
            ItemKind::PullRequest,
            state,
            title,
            &[feature],
            &[],
            days,
            ci,
        )
    };
    items.push(pull(
        "sample/agent-app",
        131,
        ItemState::Open,
        "変換中のEnterで送信しない",
        0,
        CiState::Passed,
    ));
    items.push(pull(
        "sample/agent-app",
        129,
        ItemState::Open,
        "一覧を仮想化する",
        1,
        CiState::Running,
    ));
    items.push(pull(
        "sample/agent-app",
        127,
        ItemState::Merged,
        "サイドバーを閉じられるようにする",
        3,
        CiState::Passed,
    ));
    items.push(pull(
        "sample/cli-tools",
        31,
        ItemState::Open,
        "macOSのCIを直す",
        0,
        CiState::Failed,
    ));
    items.push(pull(
        "sample/web-dashboard",
        93,
        ItemState::Open,
        "表の右端が切れる問題を直す",
        0,
        CiState::Passed,
    ));
    store.save_items(&items)?;

    let detail =
        |repo: &str, number, head: &str, checks: Vec<Check>, files: Vec<FileDiff>| PullDetail {
            repo: repo.into(),
            number,
            head_ref: head.into(),
            head_sha: format!("{number:040}"),
            base_ref: "main".into(),
            additions: files.iter().map(|f| f.additions).sum(),
            deletions: files.iter().map(|f| f.deletions).sum(),
            mergeable: Some(true),
            behind: number == 93,
            review: String::new(),
            reviews: vec![
                Review {
                    id: format!("r{number}"),
                    author: "sample-reviewer".into(),
                    verdict: Verdict::Approved,
                    created_at: at - 60 * MINUTE,
                },
                Review {
                    id: format!("d{number}"),
                    author: "sample-contributor".into(),
                    verdict: Verdict::ChangesRequested,
                    created_at: at - 40 * MINUTE,
                },
            ],
            requested: vec!["sample-designer".into()],
            files,
            checks,
            comments: vec![
                Comment {
                    id: format!("c{number}"),
                    author: "sample-owner".into(),
                    trusted: true,
                    body: "変換中の判定は `is_composing` にまとめられませんか。".into(),
                    place: Some("src/input.rs:14".into()),
                    created_at: at - 90 * MINUTE,
                },
                Comment {
                    id: format!("d{number}"),
                    author: "sample-contributor".into(),
                    trusted: false,
                    body: "手元のmacOSでも直っていました。".into(),
                    place: None,
                    created_at: at - 40 * MINUTE,
                },
            ],
            synced_at: at - MINUTE,
        };
    let check = |id, name: &str, state, seconds, log: Option<&str>| Check {
        id,
        name: name.into(),
        state,
        seconds: Some(seconds),
        log: log.map(Into::into),
        url: None,
    };
    let input_diff = FileDiff::between(
        "src/input.rs",
        "fn on_key(&mut self, key: &Key) {\n    if key.is_enter() {\n        self.submit();\n    }\n}\n",
        "fn on_key(&mut self, key: &Key) {\n    // 変換中のEnterは確定に使う\n    if key.is_enter() && !self.is_composing() {\n        self.submit();\n    }\n}\n",
    );
    let test_diff = FileDiff::between(
        "tests/input.rs",
        "",
        "#[test]\nfn enter_while_composing_does_not_submit() {\n    assert!(!submitted(\"に\", Key::Enter));\n}\n",
    );
    let passed = || {
        vec![
            check(1, "test", CiState::Passed, 74, None),
            check(2, "clippy", CiState::Passed, 41, None),
            check(3, "fmt", CiState::Passed, 8, None),
        ]
    };
    store.save_pull_detail(&detail(
        "sample/agent-app",
        131,
        "saihai/ime",
        passed(),
        vec![input_diff.clone(), test_diff],
    ))?;
    store.save_pull_detail(&detail(
        "sample/web-dashboard",
        93,
        "saihai/table",
        passed(),
        vec![input_diff],
    ))?;
    let ci_log = "error: linker `cc` not found\n  = note: No such file or directory (os error 2)\n\nerror: could not compile `cli-tools` (bin \"cli-tools\") due to 1 previous error";
    let failed = vec![
        check(4, "macos", CiState::Failed, 132, Some(ci_log)),
        check(5, "linux", CiState::Passed, 58, None),
    ];
    store.save_pull_detail(&detail(
        "sample/cli-tools",
        31,
        "saihai/ci",
        failed,
        vec![sync_diff()],
    ))?;

    let running = vec![
        check(6, "test", CiState::Running, 0, None),
        check(7, "clippy", CiState::Passed, 41, None),
        check(8, "fmt", CiState::Passed, 8, None),
    ];
    store.save_pull_detail(&detail(
        "sample/agent-app",
        129,
        "virtual-list",
        running,
        vec![sync_diff()],
    ))?;
    store.save_pull_detail(&detail(
        "sample/design-system",
        204,
        "button-spacing",
        passed(),
        vec![sync_diff()],
    ))?;

    // ---- agent-app: a plan under way, and a finished task ----
    let refs: Vec<RefSnapshot> = items[..3].iter().map(GithubItem::snapshot).collect();
    seed.plan(
        "plan-ime",
        "agent-app",
        "変換中のEnterで送信しない",
        PlanStatus::Approved,
    )?;
    seed.plan(
        "plan-sync",
        "agent-app",
        "差分同期、#候補、報告カード",
        PlanStatus::Approved,
    )?;
    seed.plan(
        "plan-offline",
        "agent-app",
        "オフライン表示と検索",
        PlanStatus::Pending,
    )?;

    let ime = seed.task(
        "t-ime",
        "agent-app",
        "plan-ime",
        "変換中のEnterで送信しない",
        TaskStatus::Review,
        AgentKind::Claude,
        70,
        |t| {
            t.pr_number = Some(131);
            t.additions = 6;
            t.deletions = 1;
            t.reported = true;
            t.finished_at = Some(at - 40 * MINUTE);
            t.result = Some(TaskResult {
                summary: "変換中のEnterを確定だけに使い、送信しないようにしました。".into(),
                changed_files: vec!["src/input.rs".into(), "tests/input.rs".into()],
                verification: "cargo test: 38 tests passed".into(),
                open_points: vec![],
                out_of_scope: vec!["貼り付け時に改行が1つ消えます。".into()],
            });
        },
    )?;
    let link = |task: &str, repo: &str, number, relation| {
        store.link(&TaskLink {
            task_id: task.into(),
            repo: repo.into(),
            number,
            relation,
        })
    };
    link(&ime.id, "sample/agent-app", 131, LinkRelation::Result)?;

    seed.task(
        "t-sync",
        "agent-app",
        "plan-sync",
        "GitHubとの差分同期を実装する",
        TaskStatus::Waiting,
        AgentKind::Claude,
        18,
        |t| {
            t.refs = vec![refs[0].clone()];
            t.additions = 84;
            t.deletions = 3;
            t.files = vec!["src/sync".into()];
        },
    )?;
    link("t-sync", "sample/agent-app", 42, LinkRelation::Source)?;
    let think = |text: &str| Event::Thought { text: text.into() };
    let look = |id: &str, title: &str, kind: &str| tool(id, title, kind, "", vec![]);
    let log = |event: Event| store.append("session-t-sync", &event);
    log(Event::Agent { text: "更新日時とETagを使えば、変わったものだけを取れます。先に取得処理を書き、そのあと保存につなぎます。".into() })?;
    for (n, path) in [
        "src/lib.rs",
        "src/db/schema.rs",
        "src/github/client.rs",
        "src/github/types.rs",
        "docs/sync.md",
    ]
    .iter()
    .enumerate()
    {
        log(tool(
            &format!("r{n}"),
            &format!("Read {path}"),
            "read",
            "",
            vec![],
        ))?;
    }
    log(tool(
        "w1",
        "Write src/sync/mod.rs",
        "edit",
        "",
        vec![sync_diff()],
    ))?;
    log(think(
        "**Checking the build**\n\nThe module is new, so `lib.rs` has to name it. I build first, and run the tests after that.",
    ))?;
    log(look("b1", "git status --short", "execute"))?;
    log(look("b2", "cargo build", "execute"))?;
    log(tool(
        "x1",
        "cargo test sync",
        "execute",
        "running 12 tests\n\ntest result: ok. 12 passed; 0 failed",
        vec![],
    ))?;
    log(Event::Agent {
        text: "取得は動きました。次は保存ですが、SQLiteのライブラリがまだ入っていません。".into(),
    })?;
    seed.ask(
        "a-permission",
        "agent-app",
        Some("t-sync"),
        2,
        AttentionBody::Permission {
            title: "cargo add rusqlite --features bundled".into(),
            detail: "取得したissueとPRを手元に保存するために使います。".into(),
            subject: "cargo add rusqlite --features bundled".into(),
            cwd: "~/worktrees/agent-app/sync".into(),
            request_id: "sample".into(),
        },
    )?;

    seed.task(
        "t-picker",
        "agent-app",
        "plan-sync",
        "#候補を番号とラベルで絞り込む",
        TaskStatus::Waiting,
        AgentKind::Codex,
        18,
        |t| {
            t.refs = vec![refs[1].clone()];
        },
    )?;
    link("t-picker", "sample/agent-app", 45, LinkRelation::Source)?;
    seed.ask("a-question", "agent-app", Some("t-picker"), 6, AttentionBody::Question {
        question: "閉じたissueも候補に出しますか?".into(),
        detail: "いまの一覧には開いているものだけがあります。閉じたものは検索したときに取りに行けます。".into(),
        choices: vec![
            Choice { label: "検索したときだけ出す".into(), description: "普段の一覧は短いままです。".into() },
            Choice { label: "いつも出す".into(), description: "最初の同期に時間がかかります。".into() },
            Choice { label: "出さない".into(), description: String::new() },
        ],
    })?;

    seed.task(
        "t-report",
        "agent-app",
        "plan-sync",
        "報告カードにテスト結果を出す",
        TaskStatus::Running,
        AgentKind::Codex,
        12,
        |t| {
            t.refs = vec![refs[2].clone()];
        },
    )?;
    link("t-report", "sample/agent-app", 48, LinkRelation::Source)?;
    store.append(
        "session-t-report",
        &Event::Agent {
            text: "結果の4項目のうち、検証結果だけを取り出してカードに渡します。".into(),
        },
    )?;
    store.append(
        "session-t-report",
        &tool(
            "e1",
            "Edit src/report/card.rs",
            "edit",
            "",
            vec![sync_diff()],
        ),
    )?;

    for (id, title) in [
        ("t-offline", "最終同期の時刻を出す"),
        ("t-closed", "閉じたissueを検索時に取得する"),
    ] {
        seed.task(
            id,
            "agent-app",
            "plan-offline",
            title,
            TaskStatus::Pending,
            AgentKind::Codex,
            0,
            |t| {
                t.session_id = None;
                t.started_at = None;
                t.worktree = None;
                if id == "t-closed" {
                    t.depends_on = vec!["t-offline".into()];
                }
            },
        )?;
    }
    seed.ask(
        "a-plan",
        "agent-app",
        None,
        1,
        AttentionBody::Plan {
            plan_id: "plan-offline".into(),
            title: "オフライン表示と検索".into(),
        },
    )?;

    let main = |event: Event| store.append("main-agent-app", &event);
    main(Event::Human {
        text: "変換中のEnterで送信されてしまうのを直して".into(),
        refs: vec![],
        images: vec![],
    })?;
    main(think(
        "Enter is handled where the key arrives, so I look there first.",
    ))?;
    main(look("m1", "Load skill: create-issue", "other"))?;
    main(look("m2", "Read src/input.rs", "read"))?;
    main(look("m3", "Read tests/input.rs", "read"))?;
    main(look("m4", "Find `src/**/*.rs`", "search"))?;
    main(look("m5", "saihai: propose_plan", "other"))?;
    main(Event::Agent {
        text: "入力欄の修正を1つのタスクで始めます。".into(),
    })?;
    main(Event::Plan {
        plan_id: "plan-ime".into(),
    })?;
    main(Event::TurnEnded {
        began: now() - 54_000,
    })?;
    main(Event::Human {
        text: "まとめて進めて".into(),
        refs,
        images: vec![],
    })?;
    main(Event::Agent {
        text: "3つのタスクに分けました。触るファイルが重ならないので、同時に進めます。".into(),
    })?;
    main(Event::Plan {
        plan_id: "plan-sync".into(),
    })?;
    store.save_report(&Report {
        id: "report-ime".into(),
        channel_id: app.id.clone(),
        title: "変換中のEnterで送信しない".into(),
        body: "変換中のEnterを確定だけに使うようにしました。macOSの日本語入力とことえりで確かめています。".into(),
        task_ids: vec![ime.id],
        decisions: vec!["Shift+Enterの改行も変換中は無効にしますか?".into()],
        out_of_scope: vec![IssueDraft {
            title: "貼り付け時に改行が1つ消える".into(),
            body: "末尾に改行があるテキストを貼り付けると、最後の改行が消えます。".into(),
            number: None,
        }],
        created_at: at - 10 * MINUTE,
        read: false,
    })?;
    main(Event::Agent {
        text: "先に頼まれていた、入力欄の修正が終わりました。".into(),
    })?;
    main(Event::Report {
        report_id: "report-ime".into(),
    })?;

    // ---- The other channels ----
    seed.plan(
        "plan-web",
        "web-dashboard",
        "検索と表の修正",
        PlanStatus::Approved,
    )?;
    seed.task(
        "t-search",
        "web-dashboard",
        "plan-web",
        "一覧の検索を速くする",
        TaskStatus::Running,
        AgentKind::Claude,
        9,
        |_| {},
    )?;
    link("t-search", "sample/web-dashboard", 88, LinkRelation::Source)?;
    seed.task(
        "t-table",
        "web-dashboard",
        "plan-web",
        "表の右端の修正",
        TaskStatus::Review,
        AgentKind::Codex,
        25,
        |t| {
            t.pr_number = Some(93);
            t.additions = 2;
            t.deletions = 1;
        },
    )?;
    link("t-table", "sample/web-dashboard", 93, LinkRelation::Result)?;

    seed.plan(
        "plan-cli",
        "cli-tools",
        "macOSのCI修正",
        PlanStatus::Approved,
    )?;
    seed.task(
        "t-ci",
        "cli-tools",
        "plan-cli",
        "macOSのCI修正",
        TaskStatus::Waiting,
        AgentKind::Codex,
        55,
        |t| {
            t.pr_number = Some(31);
            t.fix_attempts = 2;
        },
    )?;
    link("t-ci", "sample/cli-tools", 31, LinkRelation::Result)?;
    link("t-ci", "sample/cli-tools", 12, LinkRelation::Source)?;
    seed.ask(
        "a-ci",
        "cli-tools",
        Some("t-ci"),
        14,
        AttentionBody::CiFailed {
            repo: "sample/cli-tools".into(),
            number: 31,
            title: "macOSのCI修正".into(),
            check: "macos".into(),
            log: ci_log.into(),
        },
    )?;
    fill_github_inbox(&seed)?;
    fill_options(store)?;
    fill_quota(store, seed.at)?;
    for channel in ["agent-app", "web-dashboard", "cli-tools"] {
        fill_commands(store, channel)?;
    }
    println!("Filled {}", home.display());
    Ok(())
}
