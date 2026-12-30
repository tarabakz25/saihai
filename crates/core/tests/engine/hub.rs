//! A pretend GitHub for one repository, `me/app`.

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const REPO: &str = "me/app";

#[derive(Clone)]
pub struct Pull {
    pub number: u64,
    pub head: String,
    pub base: String,
    pub title: String,
    pub body: String,
    pub state: &'static str,
    pub merged: bool,
    pub mergeable: Option<bool>,
    /// Name, conclusion (empty while running) and commit, or any commit.
    pub checks: Vec<(String, String, Option<String>)>,
    /// Author, association and text.
    pub comments: Vec<(String, String, String)>,
    /// People asked to review, and labels.
    pub requested: Vec<String>,
    pub labels: Vec<String>,
}

#[derive(Default)]
pub struct Data {
    pub issues: Vec<(u64, String, String)>,
    pub issue_comments: Vec<(String, String)>,
    pub pulls: Vec<Pull>,
    /// Id, kind of subject, its number, reason, and whether it is unread.
    pub notifications: Vec<(String, &'static str, u64, &'static str, bool)>,
    /// An issue, and the number, title and state of one that closes it.
    pub closed_by: Vec<(u64, u64, &'static str, &'static str)>,
    /// Pull requests elsewhere that wait for the person's review.
    pub review_requests: Vec<(String, u64, String)>,
    /// `METHOD /path` of everything that was changed, with the payload.
    pub writes: Vec<(String, Value)>,
    /// Answers to give instead, by the start of `METHOD /path`.
    pub refuse: Vec<(String, u16, Value)>,
    /// Requests that never get an answer, by the start of `METHOD /path`.
    pub stall: Vec<String>,
    pub stalled: usize,
    pub not_modified: usize,
    clock: i64,
}

#[derive(Clone)]
pub struct Hub {
    pub url: String,
    origin: PathBuf,
    data: Arc<Mutex<Data>>,
}

impl Hub {
    pub async fn start(origin: &Path) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hub = Hub {
            url: format!("http://{}", listener.local_addr().unwrap()),
            origin: origin.to_path_buf(),
            data: Arc::default(),
        };
        let app = Router::new().fallback(answer).with_state(hub.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        hub
    }

    pub fn change<T>(&self, change: impl FnOnce(&mut Data) -> T) -> T {
        let mut data = self.data.lock();
        data.clock += 1;
        change(&mut data)
    }

    pub fn pull(&self, number: u64) -> Pull {
        let data = self.data.lock();
        let found = data.pulls.iter().find(|p| p.number == number);
        found.expect("no such pull request").clone()
    }

    pub fn change_pull(&self, number: u64, change: impl FnOnce(&mut Pull)) {
        self.change(|data| {
            let found = data.pulls.iter_mut().find(|p| p.number == number);
            change(found.expect("no such pull request"));
        });
    }

    /// The checks of the commit a pull request has now.
    pub fn check(&self, number: u64, name: &str, conclusion: &str) {
        let sha = self.head(&self.pull(number).head);
        self.change_pull(number, |pull| {
            pull.checks
                .retain(|(known, _, at)| known != name || at.as_ref() != Some(&sha));
            pull.checks
                .push((name.into(), conclusion.into(), Some(sha)));
        });
    }

    pub fn writes(&self, start: &str) -> Vec<Value> {
        let data = self.data.lock();
        let fitting = data
            .writes
            .iter()
            .filter(|(call, _)| call.starts_with(start));
        fitting.map(|(_, payload)| payload.clone()).collect()
    }

    pub fn head(&self, branch: &str) -> String {
        let out = std::process::Command::new("git")
            .args([
                "rev-parse",
                "--verify",
                "-q",
                &format!("refs/heads/{branch}"),
            ])
            .current_dir(&self.origin)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// Merges the way GitHub would for a branch that is up to date.
    pub fn merge(&self, number: u64) {
        let pull = self.pull(number);
        let head = self.head(&pull.head);
        let done = std::process::Command::new("git")
            .args(["update-ref", &format!("refs/heads/{}", pull.base), &head])
            .current_dir(&self.origin)
            .status()
            .unwrap();
        assert!(done.success());
        self.change_pull(number, |pull| {
            pull.state = "closed";
            pull.merged = true;
        });
    }

    fn pull_json(&self, data: &Data, pull: &Pull) -> Value {
        json!({
            "number": pull.number, "title": pull.title, "body": pull.body, "state": pull.state,
            "merged_at": pull.merged.then_some("2026-12-25T00:00:00Z"),
            "user": { "login": "me" }, "assignees": [], "draft": false,
            "labels": pull.labels.iter().map(|name| label(name)).collect::<Value>(),
            "requested_reviewers": pull.requested.iter()
                .map(|login| json!({ "login": login })).collect::<Value>(),
            "created_at": stamp(0), "updated_at": stamp(data.clock),
            "head": { "ref": pull.head, "sha": self.head(&pull.head) },
            "base": { "ref": pull.base },
            "additions": 1, "deletions": 0, "mergeable": pull.mergeable,
        })
    }

    fn read(&self, path: &str, query: &str) -> (u16, Value) {
        let data = self.data.lock();
        let issue = |(number, title, body): &(u64, String, String)| {
            json!({
                "number": number, "title": title, "body": body, "state": "open",
                "user": { "login": "someone" }, "labels": [{ "name": "bug", "color": "d73a4a" }],
                "assignees": [], "created_at": stamp(0), "updated_at": stamp(1),
            })
        };
        let as_issue = |pull: &Pull| {
            let mut raw = self.pull_json(&data, pull);
            raw["pull_request"] = json!({ "merged_at": raw["merged_at"] });
            raw
        };
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let pull = |number: &str| {
            let number: u64 = number.parse().ok()?;
            data.pulls.iter().find(|p| p.number == number)
        };
        let found = match parts.as_slice() {
            ["user"] => Some(json!({ "login": "me" })),
            ["users", login] => (*login != "nobody").then(|| person(&self.url, login)),
            ["notifications"] => Some(
                data.notifications
                    .iter()
                    .map(|(id, kind, number, reason, unread)| {
                        let place = if *kind == "Issue" { "issues" } else { "pulls" };
                        json!({
                            "id": id, "reason": reason, "unread": unread, "updated_at": stamp(5),
                            "repository": { "full_name": REPO },
                            "subject": {
                                "type": kind, "title": format!("About {number}"),
                                "url": format!("{}/repos/{REPO}/{place}/{number}", self.url),
                            },
                        })
                    })
                    .collect(),
            ),
            ["search", "issues"] if query.contains("review-requested") => {
                let found = data.review_requests.iter().map(|(repo, number, title)| {
                    json!({
                        "repository_url": format!("{}/repos/{repo}", self.url),
                        "number": number, "title": title, "state": "open", "body": "",
                        "user": person(&self.url, "someone"), "pull_request": {},
                        "created_at": stamp(0), "updated_at": stamp(1),
                    })
                });
                Some(json!({ "items": found.collect::<Vec<_>>() }))
            }
            ["repos", "me", "app"] => Some(json!({ "allow_squash_merge": true })),
            ["repos", "me", "app", rest @ ..] => match rest {
                ["assignees"] => Some(json!([{ "login": "me" }, { "login": "ann" }])),
                ["labels"] => Some(json!([label("bug"), label("needs work")])),
                ["issues"] => {
                    let all = data.issues.iter().map(issue);
                    Some(all.chain(data.pulls.iter().map(as_issue)).collect())
                }
                ["issues", "comments", id] => {
                    let mut all = data.pulls.iter().flat_map(|p| &p.comments);
                    all.nth(id.parse::<usize>().unwrap() - 1)
                        .map(|(_, _, text)| json!({ "body": text }))
                }
                ["issues", number] => {
                    let found = data.issues.iter().find(|i| i.0.to_string() == *number);
                    found.map(issue).or_else(|| pull(number).map(as_issue))
                }
                ["issues", number, "comments"] => Some(match pull(number) {
                    Some(pull) => numbered(pull.comments.iter().map(|(who, role, text)| {
                        json!({ "user": { "login": who }, "author_association": role, "body": text })
                    })),
                    None => numbered(data.issue_comments.iter().map(|(who, text)| {
                        json!({ "user": { "login": who }, "author_association": "NONE", "body": text })
                    })),
                }),
                ["pulls"] => {
                    let head = query.split("head=me:").nth(1).unwrap_or_default();
                    let open = data.pulls.iter();
                    Some(
                        open.filter(|p| p.state == "open" && p.head == head)
                            .map(|p| self.pull_json(&data, p))
                            .collect(),
                    )
                }
                ["pulls", number] => pull(number).map(|p| self.pull_json(&data, p)),
                ["pulls", _, "files" | "reviews" | "comments"] => Some(json!([])),
                ["commits", _, "status"] => Some(json!({ "statuses": [] })),
                ["commits", sha, "check-runs"] => {
                    let owner = data.pulls.iter().find(|p| self.head(&p.head) == *sha);
                    let runs = owner.map(|p| {
                        let here = p.checks.iter().filter(|c| c.2.as_ref().is_none_or(|at| at == sha));
                        numbered(here.map(|(name, conclusion, _)| {
                            let done = !conclusion.is_empty();
                            json!({
                                "name": name, "status": if done { "completed" } else { "in_progress" },
                                "conclusion": done.then_some(conclusion),
                            })
                        }))
                    });
                    Some(json!({ "check_runs": runs.unwrap_or_else(|| json!([])) }))
                }
                ["actions", "jobs", _, "logs"] => {
                    Some(json!("assertion failed: left == right\n##[error]Process completed"))
                }
                _ => None,
            },
            _ => None,
        };
        match found {
            Some(found) => (200, found),
            None => (404, json!({ "message": "Not Found" })),
        }
    }

    fn linked(&self, asked: &Value) -> (u16, Value) {
        assert_eq!(asked["owner"], "me");
        assert_eq!(asked["name"], "app");
        let data = self.data.lock();
        let pulls: Vec<_> = data
            .closed_by
            .iter()
            .filter(|p| asked["number"] == p.0)
            .collect();
        if pulls.is_empty() {
            let message = "Could not resolve to an Issue.";
            let nothing = json!({ "repository": { "issue": null } });
            return (
                200,
                json!({ "data": nothing, "errors": [{ "message": message }] }),
            );
        }
        let nodes = pulls.iter().map(|(_, number, title, state)| {
            json!({
                "number": number, "title": title, "isDraft": false,
                "state": state, "repository": { "nameWithOwner": REPO },
            })
        });
        let nodes = json!({ "nodes": nodes.collect::<Value>() });
        let issue = json!({ "closedByPullRequestsReferences": nodes });
        (200, json!({ "data": { "repository": { "issue": issue } } }))
    }

    fn write(&self, method: &Method, path: &str, payload: Value) -> (u16, Value) {
        if path == "/graphql" {
            return self.linked(&payload["variables"]);
        }
        let call = format!("{method} {path}");
        self.change(|data| data.writes.push((call, payload.clone())));
        if let Some(id) = path.strip_prefix("/notifications/threads/") {
            self.change(|data| {
                let found = data.notifications.iter_mut().find(|n| n.0 == id);
                found.expect("no such notification").4 = false;
            });
            return (205, json!(""));
        }
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').skip(3).collect();
        let text = |key: &str| payload[key].as_str().unwrap_or_default().to_string();
        match parts.as_slice() {
            ["issues"] => self.change(|data| {
                let number = 100 + data.issues.len() as u64;
                data.issues.push((number, text("title"), text("body")));
                (
                    201,
                    json!({ "number": number, "title": text("title"), "state": "open" }),
                )
            }),
            ["pulls"] => {
                assert!(
                    !self.head(&text("head")).is_empty(),
                    "the branch was not pushed"
                );
                assert!(
                    !self.head(&text("base")).is_empty(),
                    "there is no such base"
                );
                let number = self.change(|data| {
                    if data
                        .pulls
                        .iter()
                        .any(|p| p.head == text("head") && p.state == "open")
                    {
                        return None;
                    }
                    let number = 1 + data.pulls.len() as u64;
                    data.pulls.push(Pull {
                        number,
                        head: text("head"),
                        base: text("base"),
                        title: text("title"),
                        body: text("body"),
                        state: "open",
                        merged: false,
                        mergeable: Some(true),
                        checks: vec![],
                        comments: vec![],
                        requested: vec![],
                        labels: vec![],
                    });
                    Some(number)
                });
                match number {
                    Some(number) => {
                        let data = self.data.lock();
                        let pull = data.pulls.iter().find(|p| p.number == number).unwrap();
                        (201, self.pull_json(&data, pull))
                    }
                    None => {
                        let message = "A pull request already exists for me:x.";
                        (
                            422,
                            json!({ "message": "Validation Failed", "errors": [{ "message": message }] }),
                        )
                    }
                }
            }
            ["pulls", number] => {
                self.change_pull(number.parse().unwrap(), |pull| pull.base = text("base"));
                (200, json!({}))
            }
            ["pulls", number, "requested_reviewers"] => {
                let who = payload["reviewers"][0].as_str().unwrap().to_string();
                self.change_pull(number.parse().unwrap(), |pull| {
                    pull.requested.retain(|known| *known != who);
                    if method == Method::POST {
                        pull.requested.push(who);
                    }
                });
                (200, json!({}))
            }
            ["issues", number, "labels", rest @ ..] => {
                self.change_pull(number.parse().unwrap(), |pull| match rest {
                    [name] => pull
                        .labels
                        .retain(|known| known.replace(' ', "%20") != *name),
                    _ => pull
                        .labels
                        .push(payload["labels"][0].as_str().unwrap().into()),
                });
                (200, json!([]))
            }
            ["pulls", number, "merge"] => {
                let number = number.parse().unwrap();
                assert_eq!(self.head(&self.pull(number).head), text("sha"));
                self.merge(number);
                (200, json!({ "merged": true }))
            }
            ["issues", "comments", id] => {
                self.change(|data| {
                    let mut all = data.pulls.iter_mut().flat_map(|p| &mut p.comments);
                    all.nth(id.parse::<usize>().unwrap() - 1).unwrap().2 = text("body");
                });
                (200, json!({}))
            }
            ["issues", number] => {
                self.change_pull(number.parse().unwrap(), |pull| pull.body = text("body"));
                (200, json!({}))
            }
            ["issues", number, "comments"] => {
                let number: u64 = number.parse().unwrap();
                let id = self.pull(number).comments.len() + 1;
                self.change_pull(number, |pull| {
                    pull.comments
                        .push(("me".into(), "OWNER".into(), text("body")));
                });
                (
                    201,
                    json!({ "id": id, "body": text("body"), "user": { "login": "me" } }),
                )
            }
            _ => (200, json!({})),
        }
    }
}

/// Gives every entry its position as id.
fn numbered(entries: impl Iterator<Item = Value>) -> Value {
    entries
        .enumerate()
        .map(|(index, mut entry)| {
            entry["id"] = json!(index + 1);
            entry["created_at"] = json!(stamp(index as i64));
            entry
        })
        .collect()
}

fn label(name: &str) -> Value {
    json!({ "name": name, "color": "d73a4a" })
}

fn person(url: &str, login: &str) -> Value {
    json!({ "login": login, "avatar_url": format!("{url}/faces/{login}?v=4") })
}

fn stamp(second: i64) -> String {
    let at = chrono::DateTime::from_timestamp(1_790_000_000 + second, 0).unwrap();
    at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

async fn answer(
    State(hub): State<Hub>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let call = format!("{method} {}", uri.path());
    if let Some(login) = uri.path().strip_prefix("/faces/") {
        assert!(!headers.contains_key(header::AUTHORIZATION));
        return format!("the face of {login}").into_response();
    }
    assert_eq!(headers[header::AUTHORIZATION], "Bearer test-token");
    if hub
        .data
        .lock()
        .stall
        .iter()
        .any(|start| call.starts_with(start))
    {
        hub.data.lock().stalled += 1;
        return std::future::pending().await;
    }
    let refused = hub
        .data
        .lock()
        .refuse
        .iter()
        .find(|r| call.starts_with(&r.0))
        .cloned();
    let (status, value) = match refused {
        Some((_, status, value)) => (status, value),
        None if method == Method::GET => hub.read(uri.path(), uri.query().unwrap_or_default()),
        None => hub.write(&method, uri.path(), serde_json::from_slice(&body).unwrap()),
    };
    let text = value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_string);
    let mut hasher = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(&text, &mut hasher);
    let etag = format!("\"{:x}\"", std::hash::Hasher::finish(&hasher));
    if status == 200
        && headers
            .get(header::IF_NONE_MATCH)
            .is_some_and(|known| known == &etag)
    {
        hub.data.lock().not_modified += 1;
        return StatusCode::NOT_MODIFIED.into_response();
    }
    (
        StatusCode::from_u16(status).unwrap(),
        [(header::ETAG, etag)],
        text,
    )
        .into_response()
}
