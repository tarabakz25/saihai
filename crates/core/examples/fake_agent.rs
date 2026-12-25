//! A pretend coding agent that speaks ACP on stdin and stdout, to try the app
//! without Claude Code or Codex:
//!
//! ```sh
//! cargo build -p saihai-core --example fake_agent
//! export SAIHAI_CLAUDE_ACP=$PWD/target/debug/examples/fake_agent
//! export SAIHAI_CODEX_ACP=$SAIHAI_CLAUDE_ACP
//! ```
//!
//! It really calls the app's MCP tools and really writes files in the task's
//! worktree. Words in a message decide what it does; [`HELP`] lists them.
//! `SAIHAI_FAKE_DELAY_MS` is the pause between pieces of text (40). With
//! `SAIHAI_FAKE_QUOTA=none` it knows nothing of limits.

use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    AgentAuthCapabilities, AgentCapabilities, AuthAccount, AuthState, AuthStatusCapabilities,
    AuthStatusRequest, AuthStatusResponse, AvailableCommand, AvailableCommandsUpdate,
    CancelNotification, ContentBlock, ContentChunk, Diff, InitializeRequest, InitializeResponse,
    McpServer, NewSessionRequest, NewSessionResponse, PermissionOption, PermissionOptionKind,
    PromptRequest, PromptResponse, QuotaCapabilities, QuotaMeter, QuotaPool, QuotaStatusRequest,
    QuotaStatusResponse, QuotaStatusUpdateNotification, RequestPermissionOutcome,
    RequestPermissionRequest, ResumeSessionRequest, ResumeSessionResponse, SessionCapabilities,
    SessionConfigOption, SessionConfigOptionCategory, SessionConfigOptionValue,
    SessionConfigSelectOption, SessionId, SessionNotification, SessionResumeCapabilities,
    SessionSystemPromptCapabilities, SessionUpdate, SetSessionConfigOptionRequest,
    SetSessionConfigOptionResponse, SetSessionModeRequest, SetSessionModeResponse, StopReason,
    TextContent, ToolCall, ToolCallContent, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields,
    ToolKind, UsageUpdate,
};
use agent_client_protocol::{Agent, Client, Stdio};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

const HELP: &str = "\
これは動作確認用の偽エージェントです。次の言葉に反応します。

- 「作って」「追加」「直して」「実装」: タスクを 1 つ始めます
- 「調べて」: ファイルを変えない調査タスクを始めます
- 「計画」「分けて」: 依存関係のある 4 つのタスクを提案します

タスクへの指示に次の言葉があると、タスク側が反応します。

- 「許可」: コマンドの実行許可を求めます
- 「質問」: 選択肢つきの質問をします
- 「忘れ」: 結果を提出せずに終わります
- 「クラッシュ」: 途中でプロセスが落ちます";

type Failure = Box<dyn std::error::Error + Send + Sync>;

struct Session {
    id: SessionId,
    cwd: PathBuf,
    url: String,
    authorization: String,
    mode: Mutex<String>,
    /// The task may change no files.
    research: bool,
    model: Mutex<String>,
    effort: Mutex<String>,
    used: Mutex<u64>,
    /// Changes whenever the turn is to end.
    cancelled: watch::Sender<u64>,
}

type Sessions = Arc<Mutex<HashMap<SessionId, Arc<Session>>>>;

fn open(
    sessions: &Sessions,
    id: SessionId,
    cwd: PathBuf,
    servers: Vec<McpServer>,
    instructions: String,
) {
    let mut session = Session {
        id: id.clone(),
        cwd,
        url: String::new(),
        authorization: String::new(),
        mode: Mutex::default(),
        research: instructions.contains("This task is research"),
        model: Mutex::new("default".into()),
        effort: Mutex::new("default".into()),
        used: Mutex::default(),
        cancelled: watch::Sender::new(0),
    };
    for server in servers {
        if let McpServer::Http(http) = server {
            session.url = http.url;
            for header in http.headers {
                if header.name.eq_ignore_ascii_case("authorization") {
                    session.authorization = header.value;
                }
            }
        }
    }
    sessions.lock().unwrap().insert(id, Arc::new(session));
}

impl Session {
    /// Only the larger models can be told how hard to think.
    fn options(&self) -> Vec<SessionConfigOption> {
        let offer = |value: &'static str, name: &str, about: &str| {
            SessionConfigSelectOption::new(value, name).description(about.to_string())
        };
        let model = self.model.lock().unwrap().clone();
        let models = vec![
            offer("default", "Default (recommended)", "Large"),
            offer("large", "Large", "For complex work"),
            offer("small", "Small", "For quick answers"),
        ];
        let mut options = vec![
            SessionConfigOption::select("model", "Model", model.clone(), models)
                .category(SessionConfigOptionCategory::Model),
        ];
        if model != "small" {
            let efforts = vec![
                offer("default", "Default", ""),
                offer("low", "Low", ""),
                offer("high", "High", ""),
                offer("ultra", "Ultra", ""),
            ];
            let effort = self.effort.lock().unwrap().clone();
            options.push(
                SessionConfigOption::select("effort", "Effort", effort, efforts)
                    .category(SessionConfigOptionCategory::ThoughtLevel),
            );
        }
        options
    }
}

/// Turns so far, each of which uses up some of the plan.
static TURNS: AtomicU32 = AtomicU32::new(0);

fn pools() -> Vec<QuotaPool> {
    let used = f64::from(TURNS.load(Ordering::Relaxed)) * 5.;
    let hours = QuotaMeter::new("five_hour")
        .label("5-hour limit".to_string())
        .used_percent(used.min(100.))
        .resets_at("2100-01-01T00:00:00Z".to_string());
    // Agents do not always know everything.
    let week = QuotaMeter::new("seven_day").label("Weekly limit".to_string());
    vec![QuotaPool::new("plan", vec![hours, week])]
}

#[tokio::main]
async fn main() -> agent_client_protocol::Result<()> {
    let sessions = Sessions::default();
    let find = |sessions: &Sessions, id: &SessionId| sessions.lock().unwrap().get(id).cloned();
    let [fresh, resumed, moded, chosen, prompted, cancelled] =
        std::array::from_fn(|_| sessions.clone());
    Agent
        .v1()
        .name("fake-agent")
        .on_receive_request(
            async move |hello: InitializeRequest, responder, _cx| {
                let session = SessionCapabilities::new()
                    .resume(SessionResumeCapabilities::new())
                    .system_prompt(SessionSystemPromptCapabilities::new());
                let mut abilities = AgentCapabilities::new().session_capabilities(session);
                if std::env::var("SAIHAI_FAKE_QUOTA").as_deref() != Ok("none") {
                    let account = AuthStatusCapabilities::new();
                    abilities = abilities
                        .quota(QuotaCapabilities::new())
                        .auth(AgentAuthCapabilities::new().status(account));
                }
                responder.respond(
                    InitializeResponse::new(hello.protocol_version).agent_capabilities(abilities),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |_: QuotaStatusRequest, responder, _cx| {
                responder.respond(QuotaStatusResponse::new(pools()))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |_: AuthStatusRequest, responder, _cx| {
                let account = AuthAccount::new("Fake Max").active(true);
                let status = AuthStatusResponse::new(AuthState::Authenticated);
                responder.respond(status.accounts(vec![account]))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: NewSessionRequest, responder, cx: ConnectionTo<Client>| {
                // Tests look for the process by its number.
                let id = format!("fake-{}-{}", std::process::id(), uuid::Uuid::new_v4());
                let id = SessionId::new(id);
                let told = format!("{:?}", request.system_prompt);
                open(&fresh, id.clone(), request.cwd, request.mcp_servers, told);
                let options = find(&fresh, &id).map(|session| session.options());
                responder.respond(NewSessionResponse::new(id.clone()).config_options(options))?;
                let commands = vec![
                    AvailableCommand::new("tidy", "Tidies up (user)"),
                    AvailableCommand::new("compact", "Shortens the conversation"),
                ];
                let update = AvailableCommandsUpdate::new(commands);
                let update = SessionUpdate::AvailableCommandsUpdate(update);
                cx.send_notification(SessionNotification::new(id, update))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: ResumeSessionRequest, responder, _cx| {
                let id = request.session_id;
                let told = format!("{:?}", request.system_prompt);
                open(&resumed, id.clone(), request.cwd, request.mcp_servers, told);
                let options = find(&resumed, &id).map(|session| session.options());
                responder.respond(ResumeSessionResponse::new().config_options(options))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: SetSessionModeRequest, responder, _cx| {
                let refused = std::env::var("SAIHAI_FAKE_REFUSES").ok();
                if refused == Some(request.mode_id.to_string()) {
                    return responder
                        .respond_with_error(agent_client_protocol::Error::invalid_params());
                }
                if let Some(session) = find(&moded, &request.session_id) {
                    *session.mode.lock().unwrap() = request.mode_id.to_string();
                }
                responder.respond(SetSessionModeResponse::new())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: SetSessionConfigOptionRequest, responder, _cx| {
                let mut options = vec![];
                if let Some(session) = find(&chosen, &request.session_id)
                    && let SessionConfigOptionValue::ValueId { value } = request.value
                {
                    let place = match request.config_id.to_string().as_str() {
                        "model" => &session.model,
                        _ => &session.effort,
                    };
                    *place.lock().unwrap() = value.to_string();
                    options = session.options();
                }
                responder.respond(SetSessionConfigOptionResponse::new(options))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: PromptRequest, responder, cx: ConnectionTo<Client>| {
                let Some(session) = find(&prompted, &request.session_id) else {
                    return responder.respond(PromptResponse::new(StopReason::Refusal));
                };
                let mut text = String::new();
                for block in request.prompt {
                    if let ContentBlock::Text(part) = block {
                        text.push_str(&part.text);
                    }
                }
                let mut stop = session.cancelled.subscribe();
                stop.mark_unchanged();
                tokio::spawn(async move {
                    let turn = Turn { cx, session };
                    let reason = tokio::select! {
                        result = turn.run(&text) => {
                            if let Err(error) = result {
                                let _ = turn.say(&format!("うまくいきませんでした: {error}")).await;
                            }
                            StopReason::EndTurn
                        }
                        _ = stop.changed() => StopReason::Cancelled,
                    };
                    responder.respond(PromptResponse::new(reason))
                });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            async move |notice: CancelNotification, _cx| {
                if let Some(session) = find(&cancelled, &notice.session_id) {
                    session.cancelled.send_modify(|count| *count += 1);
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_to(Stdio::new())
        .await
}

struct Turn {
    cx: ConnectionTo<Client>,
    session: Arc<Session>,
}

fn any(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| text.contains(word))
}

async fn pause(times: u32) {
    let delay = std::env::var("SAIHAI_FAKE_DELAY_MS").ok();
    let delay = delay.and_then(|ms| ms.parse().ok()).unwrap_or(40);
    tokio::time::sleep(Duration::from_millis(delay) * times).await;
}

impl Turn {
    async fn run(&self, text: &str) -> Result<(), Failure> {
        if text == "mode" {
            let mode = self.session.mode.lock().unwrap().clone();
            return self.say(&mode).await;
        }
        // Like the real one, it says nothing about it.
        if text.starts_with("/compact") {
            return Ok(());
        }
        self.update(SessionUpdate::AgentThoughtChunk(chunk("…")))?;
        pause(10).await;
        let tools = self.rpc("tools/list", json!({})).await?;
        let is_main = tools["tools"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|tool| tool["name"] == "spawn_task"));
        if is_main {
            self.as_main(text).await?;
        } else {
            self.as_task(text).await?;
        }
        let used = {
            let mut used = self.session.used.lock().unwrap();
            *used += 9_000;
            *used
        };
        self.update(SessionUpdate::UsageUpdate(UsageUpdate::new(used, 200_000)))?;
        TURNS.fetch_add(1, Ordering::Relaxed);
        if std::env::var("SAIHAI_FAKE_QUOTA").as_deref() != Ok("none") {
            let notice = QuotaStatusUpdateNotification::new(pools());
            self.cx.send_notification(notice)?;
        }
        Ok(())
    }

    // ---- The main agent ----

    async fn as_main(&self, text: &str) -> Result<(), Failure> {
        // What came before a new conversation is no request.
        let text = text.rsplit("[End of the record.]").next().unwrap_or(text);
        if text.contains("tasks have ended") {
            return self.report(text).await;
        }
        let issues: Vec<u64> = text
            .split("<reference issue=\"")
            .skip(1)
            .filter_map(|rest| rest.split_once('"')?.0.rsplit_once('#')?.1.parse().ok())
            .collect();
        let request = text.rsplit("</reference>").next().unwrap_or(text);
        let request: Vec<&str> = request
            .split("\n\n")
            .map(str::trim)
            .filter(|part| !part.is_empty() && !part.starts_with('['))
            .collect();
        let request = request.join("\n\n");
        let first = request.lines().next().unwrap_or("添付された項目に対応する");
        let title: String = first.chars().take(40).collect();
        let prompt = format!("{request}\n\n終わったら結果を提出してください。");

        if any(&request, &["計画", "分けて"]) {
            self.say("内容を確認しました。4 つに分けて進める計画を出します。")
                .await?;
            let plan = json!({
                "title": title,
                "summary": "先に土台を作り、その上に画面とテストを載せます。文書は独立しています。",
                "tasks": [
                    { "key": "base", "title": "土台を作る", "prompt": prompt, "files": ["demo/base"], "issues": issues },
                    { "key": "ui", "title": "画面を作る", "prompt": prompt, "files": ["demo/ui"], "depends_on": ["base"] },
                    { "key": "test", "title": "テストを足す", "prompt": prompt, "files": ["demo/test"], "depends_on": ["base"] },
                    { "key": "docs", "title": "文書を書く", "prompt": prompt, "files": ["demo/docs"] },
                ],
            });
            self.tool("propose_plan", plan).await?;
            return self.say("計画を出しました。承認されたら始めます。").await;
        }
        let research = request.contains("調べて");
        let work = ["作って", "追加", "直して", "実装"];
        if !research && !any(&request, &work) && issues.is_empty() {
            return self.say(HELP).await;
        }
        self.say("わかりました。担当のエージェントに渡します。")
            .await?;
        let task =
            json!({ "title": title, "prompt": prompt, "read_only": research, "issues": issues });
        if self.tool("spawn_task", task.clone()).await.is_err() {
            // A plan is wanted even for one task.
            let mut task = task;
            task["key"] = "1".into();
            let plan =
                json!({ "title": title, "summary": "1 つのタスクで足ります。", "tasks": [task] });
            self.tool("propose_plan", plan).await?;
        }
        self.say("終わったら報告します。").await
    }

    async fn report(&self, results: &str) -> Result<(), Failure> {
        let titles: Vec<&str> = results
            .lines()
            .filter_map(|line| line.strip_prefix("## ")?.split_once(' '))
            .map(|(_, title)| title)
            .collect();
        let failed = results.matches("State: failed").count();
        let title = match (titles.as_slice(), failed) {
            ([title], 0) => format!("{title}: 終わりました"),
            (_, 0) => format!("{} 件のタスクが終わりました", titles.len()),
            _ => format!("{} 件中 {failed} 件が失敗しました", titles.len()),
        };
        let decisions = if failed > 0 {
            vec!["失敗したタスクをやり直しますか？"]
        } else {
            vec![]
        };
        let report = json!({
            "title": title,
            "body": format!("次のタスクが終わりました。\n\n- {}", titles.join("\n- ")),
            "decisions": decisions,
            "out_of_scope": [{ "title": "古い設定ファイルが残っている", "body": "今回の範囲外なので触っていません。" }],
        });
        self.tool("report", report).await?;
        self.say("報告をまとめました。").await
    }

    // ---- An agent with a task ----

    async fn as_task(&self, text: &str) -> Result<(), Failure> {
        let answered = text.contains("The person answers:");
        let research = self.session.research;
        self.say("まず、関係するファイルを読みます。").await?;
        let readme = self.session.cwd.join("README.md");
        let known = std::fs::read_to_string(&readme).unwrap_or_default();
        let read = ToolCall::new("", format!("Read {}", readme.display())).kind(ToolKind::Read);
        self.show(
            read,
            vec![known.chars().take(400).collect::<String>().into()],
        )
        .await?;

        if text.contains("conflicts with your branch") {
            self.solve_conflicts().await?;
            return self
                .submit("競合を解消しました。両方の変更を残しています。")
                .await;
        }
        if text.contains("クラッシュ") {
            self.say("これから落ちます。").await?;
            // Long enough for the words to be written out.
            tokio::time::sleep(Duration::from_millis(300)).await;
            std::process::exit(1);
        }
        if text.contains("許可") {
            let allowed = self.run_command("cargo test --workspace").await?;
            self.say(if allowed {
                "テストは通りました。"
            } else {
                "実行せずに進めます。"
            })
            .await?;
        }
        if text.contains("質問") && !answered {
            let question = json!({
                "question": "どちらの方式で進めますか？",
                "detail": "どちらでも動きますが、あとから変えるのは手間です。",
                "choices": [
                    { "label": "シンプルな方式", "description": "コードが少なく、すぐ終わります。" },
                    { "label": "拡張しやすい方式", "description": "少し長くなりますが、あとで足しやすくなります。" },
                ],
            });
            self.tool("ask_human", question).await?;
            return self.say("回答を待ちます。").await;
        }
        if research {
            return self
                .submit("調べた結果、問題は見つかりませんでした。")
                .await;
        }
        self.edit(text).await?;
        if text.contains("忘れ") {
            return self.say("変更しました。").await;
        }
        self.submit("デモ用のファイルを書きました。").await
    }

    async fn edit(&self, text: &str) -> Result<(), Failure> {
        // A file of its own for each task, so that branches do not conflict.
        let name = self.session.cwd.file_name().unwrap_or_default();
        let path = self
            .session
            .cwd
            .join("demo")
            .join(name)
            .with_extension("md");
        let old = std::fs::read_to_string(&path).ok();
        let line = text.lines().find(|line| !line.trim().is_empty());
        let new = format!(
            "{}- {}\n",
            old.as_deref().unwrap_or("# デモ\n\n"),
            line.unwrap_or("…")
        );
        std::fs::create_dir_all(self.session.cwd.join("demo"))?;
        std::fs::write(&path, &new)?;
        let call = ToolCall::new("", format!("Edit {}", path.display())).kind(ToolKind::Edit);
        self.show(call, vec![Diff::new(path, new).old_text(old).into()])
            .await
    }

    async fn submit(&self, summary: &str) -> Result<(), Failure> {
        let result = json!({
            "summary": summary,
            "verification": "偽エージェントなので、何も実行していません。",
            "open_points": ["これは動作確認用の変更です。"],
            "out_of_scope": ["README に古い手順が残っている"],
        });
        self.tool("submit_result", result).await?;
        self.say("結果を提出しました。").await
    }

    /// Keeps both sides of every conflict.
    async fn solve_conflicts(&self) -> Result<(), Failure> {
        let out = tokio::process::Command::new("git")
            .args(["diff", "--name-only", "-z", "--diff-filter=U"])
            .current_dir(&self.session.cwd)
            .output()
            .await?;
        for name in String::from_utf8(out.stdout)?
            .split('\0')
            .filter(|n| !n.is_empty())
        {
            let path = self.session.cwd.join(name);
            let old = std::fs::read_to_string(&path)?;
            let marks = ["<<<<<<< ", "=======", ">>>>>>> ", "||||||| "];
            let mut new = String::new();
            for line in old
                .lines()
                .filter(|l| !marks.iter().any(|m| l.starts_with(m)))
            {
                new.push_str(line);
                new.push('\n');
            }
            std::fs::write(&path, &new)?;
            let call = ToolCall::new("", format!("Edit {name}")).kind(ToolKind::Edit);
            self.show(call, vec![Diff::new(path, new).old_text(old).into()])
                .await?;
        }
        Ok(())
    }

    /// Pretends to run a command, once the person allows it.
    async fn run_command(&self, command: &str) -> Result<bool, Failure> {
        let id = uuid::Uuid::new_v4().to_string();
        let input = json!({ "command": command, "description": "変更を確かめるため" });
        let call = ToolCall::new(id.clone(), format!("`{command}`"))
            .kind(ToolKind::Execute)
            .raw_input(input.clone());
        self.update(SessionUpdate::ToolCall(call))?;
        let fields = ToolCallUpdateFields::new()
            .title(command.to_string())
            .kind(ToolKind::Execute)
            .raw_input(input);
        let options = vec![
            PermissionOption::new("always", "Always allow", PermissionOptionKind::AllowAlways),
            PermissionOption::new("once", "Allow", PermissionOptionKind::AllowOnce),
            PermissionOption::new("no", "Reject", PermissionOptionKind::RejectOnce),
        ];
        let request = RequestPermissionRequest::new(
            self.session.id.clone(),
            ToolCallUpdate::new(id.clone(), fields),
            options,
        );
        let answer = self.cx.send_request(request).block_task().await?;
        let allowed = matches!(
            answer.outcome,
            RequestPermissionOutcome::Selected(chosen) if chosen.option_id.to_string() == "once"
        );
        pause(20).await;
        let (status, output) = if allowed {
            (
                ToolCallStatus::Completed,
                "test result: ok. 12 passed; 0 failed",
            )
        } else {
            (ToolCallStatus::Failed, "The user declined this command")
        };
        self.finish(id, status, vec![output.to_string().into()])?;
        Ok(allowed)
    }

    // ---- What every agent does ----

    fn update(&self, update: SessionUpdate) -> Result<(), Failure> {
        let notice = SessionNotification::new(self.session.id.clone(), update);
        Ok(self.cx.send_notification(notice)?)
    }

    async fn say(&self, text: &str) -> Result<(), Failure> {
        let letters: Vec<char> = text.chars().collect();
        for piece in letters.chunks(6) {
            let piece: String = piece.iter().collect();
            self.update(SessionUpdate::AgentMessageChunk(chunk(&piece)))?;
            pause(1).await;
        }
        // The next words may follow in the same message.
        self.update(SessionUpdate::AgentMessageChunk(chunk("\n\n")))
    }

    async fn show(&self, call: ToolCall, content: Vec<ToolCallContent>) -> Result<(), Failure> {
        let id = uuid::Uuid::new_v4().to_string();
        let mut call = call.status(ToolCallStatus::InProgress);
        call.tool_call_id = id.clone().into();
        self.update(SessionUpdate::ToolCall(call))?;
        pause(10).await;
        self.finish(id, ToolCallStatus::Completed, content)
    }

    fn finish(
        &self,
        id: String,
        status: ToolCallStatus,
        content: Vec<ToolCallContent>,
    ) -> Result<(), Failure> {
        let fields = ToolCallUpdateFields::new().status(status).content(content);
        self.update(SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            id, fields,
        )))
    }

    /// Calls one of the app's tools, and shows that it does.
    async fn tool(&self, name: &str, args: Value) -> Result<String, Failure> {
        let id = uuid::Uuid::new_v4().to_string();
        let call = ToolCall::new(id.clone(), name.to_string())
            .name(format!("mcp__saihai__{name}"))
            .raw_input(args.clone());
        self.update(SessionUpdate::ToolCall(call))?;
        let result = self
            .rpc("tools/call", json!({ "name": name, "arguments": args }))
            .await?;
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        let failed = result["isError"] == true;
        let status = if failed {
            ToolCallStatus::Failed
        } else {
            ToolCallStatus::Completed
        };
        self.finish(id, status, vec![text.to_string().into()])?;
        if failed {
            return Err(text.into());
        }
        Ok(text.to_string())
    }

    async fn rpc(&self, method: &str, params: Value) -> Result<Value, Failure> {
        let message = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let answer: Value = reqwest::Client::new()
            .post(&self.session.url)
            .header("Authorization", &self.session.authorization)
            .json(&message)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(answer["result"].clone())
    }
}

fn chunk(text: &str) -> ContentChunk {
    ContentChunk::new(ContentBlock::Text(TextContent::new(text)))
}
