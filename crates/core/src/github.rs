//! The GitHub API client. Reads go through ETags, so asking again when
//! nothing changed costs none of the rate limit.
//!
//! The token comes from the `gh` command (or `GH_TOKEN`) each time the app
//! starts and is only ever held in memory.

use crate::model::*;
use crate::{git, shell};
use anyhow::{Context as _, Result, bail};
use reqwest::{Method, StatusCode, header};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

const API: &str = "https://api.github.com";
/// Lines of a failed job's log worth showing to a person or an agent.
const LOG_LINES: usize = 60;
/// How far back notifications are read, and how many pages of 50 at most.
const NOTIFICATION_DAYS: i64 = 14;
const NOTIFICATION_PAGES: usize = 4;
/// Pull requests that an issue names under "Development", closed ones too.
const LINKED_PULLS: &str = "query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    issue(number: $number) {
      closedByPullRequestsReferences(first: 20, includeClosedPrs: true) {
        nodes { number title state isDraft repository { nameWithOwner } }
      }
    }
  }
}";
/// A picture larger than this is no avatar.
const FACE_LIMIT: usize = 2 * 1024 * 1024;

pub struct Github {
    http: reqwest::Client,
    api: String,
    token: String,
    store: Arc<crate::store::Store>,
    /// Where the pictures of the people seen so far are, by login.
    faces: parking_lot::Mutex<HashMap<String, String>>,
}

/// A GET that either brought something new or confirmed the stored copy.
struct Fetched {
    body: Value,
    next: Option<String>,
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

fn time(value: &Value) -> Millis {
    value
        .as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map_or(0, |t| t.timestamp_millis())
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// Where the pull requests linked to an issue are saved. It only looks like an
/// address, to go with the rest of the repository.
pub(crate) fn linked_pulls_key(repo: &str, number: u64) -> String {
    format!("linked:/repos/{repo}/issues/{number}")
}

pub async fn token() -> Option<String> {
    for name in ["GH_TOKEN", "GITHUB_TOKEN"] {
        if let Ok(token) = std::env::var(name)
            && !token.trim().is_empty()
        {
            return Some(token.trim().to_string());
        }
    }
    let out = shell::run(
        "gh",
        ["auth", "token", "--hostname", "github.com"],
        None,
        Duration::from_secs(10),
    )
    .await
    .ok()?;
    let token = out.trim();
    (!token.is_empty()).then(|| token.to_string())
}

impl Github {
    pub fn new(token: String, store: Arc<crate::store::Store>) -> Result<Self> {
        let api = std::env::var("SAIHAI_GITHUB_API").unwrap_or_else(|_| API.into());
        Self::with_api(api, token, store)
    }

    pub fn with_api(api: String, token: String, store: Arc<crate::store::Store>) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("saihai/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(40))
            .build()?;
        Ok(Self {
            http,
            api,
            token,
            store,
            faces: Default::default(),
        })
    }

    fn request(&self, method: Method, url: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, url)
            .bearer_auth(&self.token)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.api)
    }

    async fn get_url(&self, url: &str) -> Result<Fetched> {
        let cached = self.store.cached(url)?;
        let mut request = self.request(Method::GET, url);
        if let Some((etag, _)) = &cached {
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        let response = request.send().await.context("GitHub cannot be reached")?;
        let next = next_page(response.headers());
        if response.status() == StatusCode::NOT_MODIFIED
            && let Some((_, body)) = cached
        {
            return self.fetched(&body, next);
        }
        let etag = response
            .headers()
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let body = read(response).await?;
        if let Some(etag) = etag {
            self.store.cache(url, &etag, &body)?;
        }
        self.fetched(&body, next)
    }

    fn fetched(&self, body: &str, next: Option<String>) -> Result<Fetched> {
        let body = serde_json::from_str(body)?;
        find_faces(&body, &mut self.faces.lock());
        Ok(Fetched { body, next })
    }

    async fn get(&self, path: &str) -> Result<Value> {
        Ok(self.get_url(&self.url(path)).await?.body)
    }

    async fn send(&self, method: Method, path: &str, body: Value) -> Result<Value> {
        let response = self
            .request(method, &self.url(path))
            .json(&body)
            .send()
            .await
            .context("GitHub cannot be reached")?;
        let body = read(response).await?;
        if body.trim().is_empty() {
            return Ok(Value::Null);
        }
        Ok(serde_json::from_str(&body)?)
    }

    pub async fn viewer(&self) -> Result<String> {
        Ok(text(&self.get("/user").await?["login"]))
    }

    /// What happened lately, read or not, the latest first.
    pub async fn notifications(&self) -> Result<Vec<Notification>> {
        // Whole days keep the address, and with it the stored copy, the same.
        let today = chrono::Utc::now().date_naive();
        let since = today - chrono::Duration::days(NOTIFICATION_DAYS);
        let mut url = Some(self.url(&format!(
            "/notifications?all=true&since={since}T00:00:00Z&per_page=50"
        )));
        let mut found = Vec::new();
        for _ in 0..NOTIFICATION_PAGES {
            let Some(page) = url.take() else { break };
            let fetched = self.get_url(&page).await?;
            found.extend(list(&fetched.body).iter().map(parse_notification));
            url = fetched.next;
        }
        found.sort_by_key(|n| std::cmp::Reverse(n.updated_at));
        // A page can move on while the next one is read.
        let mut seen = std::collections::HashSet::new();
        found.retain(|n| seen.insert(n.id.clone()));
        Ok(found)
    }

    pub async fn mark_notification_read(&self, id: &str) -> Result<()> {
        let path = format!("/notifications/threads/{id}");
        self.send(Method::PATCH, &path, json!({})).await?;
        Ok(())
    }

    /// Open pull requests, in any repository, that wait for the viewer.
    pub async fn review_requests(&self) -> Result<Vec<GithubItem>> {
        let mut url = reqwest::Url::parse(&self.url("/search/issues"))?;
        url.query_pairs_mut()
            .append_pair("q", "is:open is:pr review-requested:@me archived:false")
            .append_pair("sort", "updated")
            .append_pair("per_page", "50");
        let body = self.get_url(url.as_str()).await?.body;
        let found = list(&body["items"]).iter().filter_map(|raw| {
            let (_, repo) = raw["repository_url"].as_str()?.split_once("/repos/")?;
            Some(parse_item(repo, raw))
        });
        Ok(found.collect())
    }

    /// The picture of a person or an app.
    pub async fn face(&self, login: &str) -> Result<Vec<u8>> {
        let known = self.faces.lock().get(login).cloned();
        let address = match known {
            Some(address) => address,
            None => {
                let mut url = reqwest::Url::parse(&self.url("/users"))?;
                if let Ok(mut path) = url.path_segments_mut() {
                    path.push(login);
                }
                text(&self.get_url(url.as_str()).await?.body["avatar_url"])
            }
        };
        let mut url = reqwest::Url::parse(&address).context("GitHub named no picture")?;
        url.query_pairs_mut().append_pair("s", "96");
        // Pictures are public, so the token stays here.
        let response = self.http.get(url).send().await?.error_for_status()?;
        let picture = response.bytes().await?;
        anyhow::ensure!(
            !picture.is_empty() && picture.len() <= FACE_LIMIT,
            "that is no picture"
        );
        Ok(picture.to_vec())
    }

    /// Brings the mirror of one repository up to date. The first time only
    /// what is open is fetched; after that, only what changed.
    pub async fn sync(&self, repo: &str) -> Result<Vec<GithubItem>> {
        let key = format!("since:{repo}");
        let since = self.store.setting(&key)?;
        let filter = match &since {
            Some(since) => format!("state=all&since={since}"),
            None => "state=open".to_string(),
        };
        let mut url = Some(self.url(&format!(
            "/repos/{repo}/issues?{filter}&sort=updated&direction=desc&per_page=100"
        )));
        let mut changed = Vec::new();
        let mut newest: Option<String> = None;
        while let Some(page) = url.take() {
            let fetched = self.get_url(&page).await?;
            for raw in list(&fetched.body) {
                if newest.is_none() {
                    newest = raw["updated_at"].as_str().map(str::to_string);
                }
                let mut item = parse_item(repo, raw);
                if let Some(known) = self.store.item(repo, item.number)? {
                    item.ci = known.ci;
                    if known == item {
                        continue;
                    }
                }
                changed.push(item);
            }
            url = fetched.next;
        }
        self.store.save_items(&changed)?;
        // `since` is inclusive, so the newest item comes back next time and
        // the answer stays cacheable until something really changes.
        if let Some(newest) = newest.or(since) {
            self.store.set_setting(&key, &newest)?;
        }
        Ok(changed)
    }

    /// Fetches one issue or pull request, for closed ones that the mirror
    /// does not hold.
    pub async fn fetch_item(&self, repo: &str, number: u64) -> Result<GithubItem> {
        let raw = self.get(&format!("/repos/{repo}/issues/{number}")).await?;
        let mut item = parse_item(repo, &raw);
        if let Some(known) = self.store.item(repo, number)? {
            item.ci = known.ci;
        }
        self.store.save_items(std::slice::from_ref(&item))?;
        Ok(item)
    }

    /// Finds closed issues and pull requests by title.
    pub async fn search_closed(&self, repo: &str, words: &str) -> Result<Vec<GithubItem>> {
        let words: String = words
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { ' ' })
            .collect();
        let mut url = reqwest::Url::parse(&self.url("/search/issues"))?;
        url.query_pairs_mut()
            .append_pair(
                "q",
                &format!("repo:{repo} state:closed in:title {}", words.trim()),
            )
            .append_pair("per_page", "20");
        let body = self.get_url(url.as_str()).await?.body;
        let items: Vec<_> = list(&body["items"])
            .iter()
            .map(|raw| parse_item(repo, raw))
            .collect();
        self.store.save_items(&items)?;
        Ok(items)
    }

    /// Every page of a list, up to a thousand entries.
    async fn get_all(&self, path: &str) -> Result<Vec<Value>> {
        let mut all = Vec::new();
        for page in 1..=10 {
            let body = self
                .get(&format!("{path}?per_page=100&page={page}"))
                .await?;
            let entries = list(&body);
            all.extend_from_slice(entries);
            if entries.len() < 100 {
                break;
            }
        }
        Ok(all)
    }

    /// Every comment on an issue, for the agent that works on it.
    pub async fn issue_comments(&self, repo: &str, number: u64) -> Result<Vec<Comment>> {
        let raw = self
            .get_all(&format!("/repos/{repo}/issues/{number}/comments"))
            .await?;
        Ok(raw.iter().map(|c| parse_comment(c, "issue")).collect())
    }

    /// Reads the pull requests linked to an issue, and saves them.
    pub async fn linked_pulls(&self, repo: &str, number: u64) -> Result<Vec<PullLink>> {
        let (owner, name) = repo.split_once('/').context("that is no repository")?;
        let asked = json!({
            "query": LINKED_PULLS,
            "variables": { "owner": owner, "name": name, "number": number },
        });
        let answer = self.send(Method::POST, "/graphql", asked).await?;
        // GraphQL reports errors in an answer that is otherwise fine.
        if let Some(error) = list(&answer["errors"]).first() {
            bail!("GitHub said: {}", text(&error["message"]));
        }
        let found = &answer["data"]["repository"]["issue"]["closedByPullRequestsReferences"];
        let links: Vec<PullLink> = list(&found["nodes"])
            .iter()
            .filter_map(|raw| {
                Some(PullLink {
                    repo: text(&raw["repository"]["nameWithOwner"]),
                    number: raw["number"].as_u64()?,
                    title: text(&raw["title"]),
                    state: match raw["state"].as_str()? {
                        "MERGED" => ItemState::Merged,
                        "CLOSED" => ItemState::Closed,
                        _ => ItemState::Open,
                    },
                    draft: raw["isDraft"].as_bool().unwrap_or(false),
                })
            })
            .collect();
        let saved = serde_json::to_string(&links)?;
        self.store
            .cache(&linked_pulls_key(repo, number), "", &saved)?;
        Ok(links)
    }

    /// Everything the pull request page needs, saved for the next time.
    pub async fn pull(&self, repo: &str, number: u64) -> Result<PullDetail> {
        let base = format!("/repos/{repo}/pulls/{number}");
        let raw = self.get(&base).await?;
        let sha = text(&raw["head"]["sha"]);
        let checks_path = format!("/repos/{repo}/commits/{sha}/check-runs?per_page=100");
        let status_path = format!("/repos/{repo}/commits/{sha}/status");
        let files_path = format!("{base}/files");
        let reviews_path = format!("{base}/reviews");
        let inline_path = format!("{base}/comments");
        let (checks, status, files, reviews, inline, talk) = tokio::join!(
            self.get(&checks_path),
            self.get(&status_path),
            self.get_all(&files_path),
            self.get_all(&reviews_path),
            self.get_all(&inline_path),
            self.issue_comments(repo, number),
        );
        let (checks, status) = (allowed(checks)?, allowed(status)?);
        let mut checks: Vec<Check> = list(&checks["check_runs"])
            .iter()
            .map(parse_check)
            .collect();
        checks.extend(list(&status["statuses"]).iter().map(parse_status));
        for check in checks.iter_mut().filter(|c| c.state == CiState::Failed) {
            check.log = self.failure_log(repo, check).await;
        }

        let reviews = reviews?;
        let mut comments = talk?;
        comments.extend(
            reviews
                .iter()
                .filter(|r| !text(&r["body"]).trim().is_empty())
                .map(|r| parse_comment(r, "review")),
        );
        comments.extend(inline?.iter().map(|c| parse_comment(c, "inline")));
        comments.sort_by_key(|c| c.created_at);

        let mut item = parse_item(repo, &raw);
        item.kind = ItemKind::PullRequest;
        if !raw["merged_at"].is_null() {
            item.state = ItemState::Merged;
        }
        item.ci = combine(&checks);
        self.store.save_items(std::slice::from_ref(&item))?;

        let detail = PullDetail {
            repo: repo.to_string(),
            number,
            head_ref: text(&raw["head"]["ref"]),
            head_sha: sha,
            base_ref: text(&raw["base"]["ref"]),
            additions: raw["additions"].as_u64().unwrap_or(0),
            deletions: raw["deletions"].as_u64().unwrap_or(0),
            mergeable: raw["mergeable"].as_bool(),
            behind: raw["mergeable_state"] == "behind",
            review: review_state(&reviews),
            reviews: reviews.iter().filter_map(parse_review).collect(),
            requested: requested(&raw),
            files: files?
                .iter()
                .map(|f| FileDiff {
                    path: text(&f["filename"]),
                    additions: f["additions"].as_u64().unwrap_or(0),
                    deletions: f["deletions"].as_u64().unwrap_or(0),
                    patch: text(&f["patch"]),
                })
                .collect(),
            checks,
            comments,
            synced_at: now(),
        };
        self.store.save_pull_detail(&detail)?;
        Ok(detail)
    }

    /// People who can be asked to review in a repository.
    pub async fn people(&self, repo: &str) -> Result<Vec<String>> {
        let found = self.get_all(&format!("/repos/{repo}/assignees")).await?;
        Ok(found.iter().map(|person| text(&person["login"])).collect())
    }

    pub async fn labels(&self, repo: &str) -> Result<Vec<Label>> {
        let found = self.get_all(&format!("/repos/{repo}/labels")).await?;
        Ok(found.iter().map(parse_label).collect())
    }

    /// Asks somebody to review a pull request, or takes that back.
    pub async fn ask_review(&self, repo: &str, number: u64, who: &str, ask: bool) -> Result<()> {
        let method = if ask { Method::POST } else { Method::DELETE };
        let path = format!("/repos/{repo}/pulls/{number}/requested_reviewers");
        self.send(method, &path, json!({ "reviewers": [who] }))
            .await?;
        Ok(())
    }

    /// Puts a label on an issue or pull request, or takes it off.
    pub async fn set_label(&self, repo: &str, number: u64, name: &str, on: bool) -> Result<()> {
        let path = format!("/repos/{repo}/issues/{number}/labels");
        if on {
            self.send(Method::POST, &path, json!({ "labels": [name] }))
                .await?;
            return Ok(());
        }
        // A name may hold spaces and slashes.
        let mut url = reqwest::Url::parse(&self.url(&path))?;
        if let Ok(mut path) = url.path_segments_mut() {
            path.push(name);
        }
        let path = url.as_str().strip_prefix(&self.api).unwrap_or_default();
        self.send(Method::DELETE, path, json!({})).await?;
        Ok(())
    }

    async fn failure_log(&self, repo: &str, check: &Check) -> Option<String> {
        let key = self.url(&format!("/repos/{repo}/actions/jobs/{}/logs", check.id));
        if let Ok(Some((_, log))) = self.store.cached(&key) {
            return Some(log);
        }
        let response = self.request(Method::GET, &key).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let log = failure_lines(&response.text().await.ok()?);
        // A finished job's log never changes.
        let _ = self.store.cache(&key, "", &log);
        Some(log)
    }

    pub async fn create_issue(&self, repo: &str, title: &str, body: &str) -> Result<GithubItem> {
        let raw = self
            .send(
                Method::POST,
                &format!("/repos/{repo}/issues"),
                json!({ "title": title, "body": body }),
            )
            .await?;
        let item = parse_item(repo, &raw);
        self.store.save_items(std::slice::from_ref(&item))?;
        Ok(item)
    }

    pub async fn create_pull(
        &self,
        repo: &str,
        head: &str,
        base: &str,
        title: &str,
        body: &str,
    ) -> Result<u64> {
        let path = format!("/repos/{repo}/pulls");
        let payload = json!({ "title": title, "head": head, "base": base, "body": body });
        let raw = match self.send(Method::POST, &path, payload).await {
            // Made just before the app ended last time.
            Err(error) if error.to_string().contains("already exists") => {
                let owner = repo.split('/').next().unwrap_or_default();
                let open = self
                    .get(&format!("{path}?state=open&head={owner}:{head}"))
                    .await?;
                list(&open).first().cloned().ok_or(error)?
            }
            other => other?,
        };
        let number = raw["number"]
            .as_u64()
            .context("GitHub did not number the pull request")?;
        let mut item = parse_item(repo, &raw);
        item.kind = ItemKind::PullRequest;
        self.store.save_items(&[item])?;
        Ok(number)
    }

    /// Changes the branch a pull request is to be merged into.
    pub async fn set_base(&self, repo: &str, number: u64, base: &str) -> Result<()> {
        self.send(
            Method::PATCH,
            &format!("/repos/{repo}/pulls/{number}"),
            json!({ "base": base }),
        )
        .await?;
        Ok(())
    }

    /// Comments on the conversation, or on one line of the diff.
    pub async fn comment(
        &self,
        repo: &str,
        number: u64,
        body: &str,
        line: Option<(&str, u64, bool)>,
    ) -> Result<()> {
        let (path, payload, kind) = match line {
            None => (
                format!("/repos/{repo}/issues/{number}/comments"),
                json!({ "body": body }),
                "issue",
            ),
            Some((file, line, removed)) => {
                let head = self.get(&format!("/repos/{repo}/pulls/{number}")).await?;
                (
                    format!("/repos/{repo}/pulls/{number}/comments"),
                    json!({
                        "body": body,
                        "commit_id": head["head"]["sha"],
                        "path": file,
                        "line": line,
                        "side": if removed { "LEFT" } else { "RIGHT" },
                    }),
                    "inline",
                )
            }
        };
        let raw = self.send(Method::POST, &path, payload).await?;
        // The agent hears about this directly; do not deliver it twice.
        let comment = parse_comment(&raw, kind);
        self.store.first_time(&seen_key(repo, number, &comment))?;
        Ok(())
    }

    /// The method that changes a text, and the path it is at.
    fn passage(at: &Passage) -> Result<(Method, String)> {
        let Passage { repo, number, .. } = at;
        let Some(comment) = &at.comment else {
            return Ok((Method::PATCH, format!("/repos/{repo}/issues/{number}")));
        };
        Ok(match comment.split_once('-') {
            Some(("issue", id)) => (Method::PATCH, format!("/repos/{repo}/issues/comments/{id}")),
            Some(("inline", id)) => (Method::PATCH, format!("/repos/{repo}/pulls/comments/{id}")),
            Some(("review", id)) => (
                Method::PUT,
                format!("/repos/{repo}/pulls/{number}/reviews/{id}"),
            ),
            _ => bail!("there is no such comment"),
        })
    }

    pub async fn text(&self, at: &Passage) -> Result<String> {
        let (_, path) = Self::passage(at)?;
        Ok(text(&self.get(&path).await?["body"]))
    }

    pub async fn set_text(&self, at: &Passage, body: &str) -> Result<()> {
        let (method, path) = Self::passage(at)?;
        self.send(method, &path, json!({ "body": body })).await?;
        Ok(())
    }

    /// Approves (where GitHub allows it) and merges exactly `sha`.
    pub async fn merge(
        &self,
        repo: &str,
        number: u64,
        sha: &str,
        author_is_viewer: bool,
    ) -> Result<()> {
        if !author_is_viewer {
            let approval = json!({ "event": "APPROVE", "commit_id": sha });
            let path = format!("/repos/{repo}/pulls/{number}/reviews");
            // Where an approval is really needed, the merge itself says so.
            if let Err(error) = self.send(Method::POST, &path, approval).await {
                tracing::warn!(%error, "merging without an approval");
            }
        }
        let settings = self.get(&format!("/repos/{repo}")).await?;
        let method = ["squash", "merge", "rebase"]
            .into_iter()
            .find(|method| {
                let key = match *method {
                    "merge" => "allow_merge_commit",
                    "squash" => "allow_squash_merge",
                    _ => "allow_rebase_merge",
                };
                settings[key].as_bool().unwrap_or(false)
            })
            .unwrap_or("merge");
        self.send(
            Method::PUT,
            &format!("/repos/{repo}/pulls/{number}/merge"),
            json!({ "sha": sha, "merge_method": method }),
        )
        .await?;
        Ok(())
    }
}

pub fn seen_key(repo: &str, number: u64, comment: &Comment) -> String {
    format!("comment:{repo}#{number}:{}", comment.id)
}

/// Leaves out what the token may not read. Any other failure stays one: checks
/// that could not be read must not pass for checks that do not exist.
fn allowed(answer: Result<Value>) -> Result<Value> {
    match answer {
        Err(error)
            if ["GitHub answered 403", "GitHub answered 404"]
                .iter()
                .any(|start| error.to_string().starts_with(start)) =>
        {
            Ok(Value::Null)
        }
        other => other,
    }
}

async fn read(response: reqwest::Response) -> Result<String> {
    let status = response.status();
    let limited = response
        .headers()
        .get("x-ratelimit-remaining")
        .is_some_and(|v| v == "0");
    let body = response.text().await?;
    if status.is_success() {
        return Ok(body);
    }
    if limited
        && matches!(
            status,
            StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
        )
    {
        bail!("GitHub's rate limit is used up for now");
    }
    let reason: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let mut message = text(&reason["message"]);
    for error in list(&reason["errors"]) {
        let detail = error["message"].as_str().or(error.as_str());
        if let Some(detail) = detail {
            message.push_str(": ");
            message.push_str(detail);
        }
    }
    bail!("GitHub answered {}: {message}", status.as_u16())
}

fn next_page(headers: &header::HeaderMap) -> Option<String> {
    let links = headers.get(header::LINK)?.to_str().ok()?;
    links.split(',').find_map(|link| {
        let (url, rel) = link.split_once(';')?;
        rel.contains("rel=\"next\"").then(|| {
            url.trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .to_string()
        })
    })
}

fn parse_item(repo: &str, raw: &Value) -> GithubItem {
    let pull = &raw["pull_request"];
    let merged = !pull["merged_at"].is_null();
    GithubItem {
        repo: repo.to_string(),
        number: raw["number"].as_u64().unwrap_or(0),
        kind: if pull.is_object() {
            ItemKind::PullRequest
        } else {
            ItemKind::Issue
        },
        state: match raw["state"].as_str() {
            _ if merged => ItemState::Merged,
            Some("open") => ItemState::Open,
            _ => ItemState::Closed,
        },
        title: text(&raw["title"]),
        body: text(&raw["body"]),
        author: text(&raw["user"]["login"]),
        assignees: list(&raw["assignees"])
            .iter()
            .map(|a| text(&a["login"]))
            .collect(),
        labels: list(&raw["labels"]).iter().map(parse_label).collect(),
        created_at: time(&raw["created_at"]),
        updated_at: time(&raw["updated_at"]),
        draft: raw["draft"].as_bool().unwrap_or(false),
        ci: CiState::None,
    }
}

fn parse_label(raw: &Value) -> Label {
    Label {
        name: text(&raw["name"]),
        color: text(&raw["color"]),
    }
}

fn parse_review(raw: &Value) -> Option<Review> {
    let verdict = match raw["state"].as_str()? {
        "APPROVED" => Verdict::Approved,
        "CHANGES_REQUESTED" => Verdict::ChangesRequested,
        "COMMENTED" => Verdict::Commented,
        "DISMISSED" => Verdict::Dismissed,
        // Not handed in yet.
        _ => return None,
    };
    let Comment {
        id,
        author,
        created_at,
        ..
    } = parse_comment(raw, "review");
    Some(Review {
        id,
        author,
        verdict,
        created_at,
    })
}

fn requested(raw: &Value) -> Vec<String> {
    let people = list(&raw["requested_reviewers"]).iter();
    let teams = list(&raw["requested_teams"]).iter();
    people
        .map(|person| text(&person["login"]))
        .chain(teams.map(|team| format!("@{}", text(&team["name"]))))
        .collect()
}

fn parse_notification(raw: &Value) -> Notification {
    let subject = &raw["subject"];
    let kind = text(&subject["type"]);
    let repo = text(&raw["repository"]["full_name"]);
    let last = subject["url"]
        .as_str()
        .and_then(|url| url.rsplit('/').next());
    let numbered = matches!(kind.as_str(), "PullRequest" | "Issue");
    let number = last.filter(|_| numbered).and_then(|last| last.parse().ok());
    let page = match (kind.as_str(), number, last) {
        ("PullRequest", Some(number), _) => format!("/pull/{number}"),
        ("Issue", Some(number), _) => format!("/issues/{number}"),
        ("Commit", _, Some(sha)) => format!("/commit/{sha}"),
        ("CheckSuite" | "WorkflowRun", ..) => "/actions".into(),
        ("Release", ..) => "/releases".into(),
        ("Discussion", ..) => "/discussions".into(),
        _ => String::new(),
    };
    Notification {
        id: text(&raw["id"]),
        url: format!("https://github.com/{repo}{page}"),
        repo,
        subject: kind,
        title: text(&subject["title"]),
        number,
        reason: text(&raw["reason"]),
        updated_at: time(&raw["updated_at"]),
        unread: raw["unread"].as_bool().unwrap_or(false),
    }
}

/// Notes the picture of everyone who is mentioned anywhere in an answer.
fn find_faces(value: &Value, faces: &mut HashMap<String, String>) {
    match value {
        Value::Array(entries) => entries.iter().for_each(|entry| find_faces(entry, faces)),
        Value::Object(fields) => {
            if let (Some(login), Some(url)) = (
                fields.get("login").and_then(Value::as_str),
                fields.get("avatar_url").and_then(Value::as_str),
            ) && faces.get(login).is_none_or(|known| known != url)
            {
                faces.insert(login.into(), url.into());
            }
            fields.values().for_each(|entry| find_faces(entry, faces));
        }
        _ => {}
    }
}

fn parse_check(raw: &Value) -> Check {
    let state = match (raw["status"].as_str(), raw["conclusion"].as_str()) {
        (Some("completed"), Some("success" | "neutral" | "skipped")) => CiState::Passed,
        (Some("completed"), _) => CiState::Failed,
        _ => CiState::Running,
    };
    let (start, end) = (time(&raw["started_at"]), time(&raw["completed_at"]));
    Check {
        id: raw["id"].as_u64().unwrap_or(0),
        name: text(&raw["name"]),
        state,
        seconds: (start > 0 && end >= start).then(|| (end - start) / 1000),
        log: None,
        url: raw["html_url"].as_str().map(str::to_string),
    }
}

fn parse_status(raw: &Value) -> Check {
    Check {
        id: raw["id"].as_u64().unwrap_or(0),
        name: text(&raw["context"]),
        state: match raw["state"].as_str() {
            Some("success") => CiState::Passed,
            Some("pending") => CiState::Running,
            _ => CiState::Failed,
        },
        seconds: None,
        log: raw["description"].as_str().map(str::to_string),
        url: raw["target_url"].as_str().map(str::to_string),
    }
}

fn combine(checks: &[Check]) -> CiState {
    if checks.is_empty() {
        CiState::None
    } else if checks.iter().any(|c| c.state == CiState::Running) {
        // Wait for the whole picture before calling it a failure.
        CiState::Running
    } else if checks.iter().any(|c| c.state == CiState::Failed) {
        CiState::Failed
    } else {
        CiState::Passed
    }
}

fn parse_comment(raw: &Value, kind: &str) -> Comment {
    let place = raw["path"].as_str().map(|path| {
        match raw["line"].as_u64().or(raw["original_line"].as_u64()) {
            Some(line) => format!("{path}:{line}"),
            None => path.to_string(),
        }
    });
    let created = if raw["created_at"].is_null() {
        &raw["submitted_at"]
    } else {
        &raw["created_at"]
    };
    Comment {
        id: format!("{kind}-{}", raw["id"].as_u64().unwrap_or(0)),
        author: text(&raw["user"]["login"]),
        trusted: matches!(
            raw["author_association"].as_str(),
            Some("OWNER" | "MEMBER" | "COLLABORATOR")
        ),
        body: text(&raw["body"]),
        place,
        created_at: time(created),
    }
}

fn review_state(reviews: &[Value]) -> String {
    let mut latest = std::collections::HashMap::new();
    for review in reviews {
        let state = review["state"].as_str().unwrap_or_default();
        if matches!(state, "APPROVED" | "CHANGES_REQUESTED" | "DISMISSED") {
            latest.insert(text(&review["user"]["login"]), state);
        }
    }
    if latest.values().any(|s| *s == "CHANGES_REQUESTED") {
        "Changes requested".into()
    } else if latest.values().any(|s| *s == "APPROVED") {
        "Approved".into()
    } else {
        "Not reviewed".into()
    }
}

/// The part of a job log around its last error, without timestamps.
fn failure_lines(log: &str) -> String {
    let lines: Vec<&str> = log
        .lines()
        .map(|line| match line.split_once(' ') {
            Some((stamp, rest)) if stamp.ends_with('Z') && stamp.contains('T') => rest,
            _ => line,
        })
        .filter(|line| !line.starts_with("##[group]") && !line.starts_with("##[endgroup]"))
        .collect();
    let end = lines
        .iter()
        .rposition(|line| line.starts_with("##[error]"))
        .map_or(lines.len(), |index| index + 1);
    lines[end.saturating_sub(LOG_LINES)..end]
        .iter()
        .map(|line| line.trim_start_matches("##[error]"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Issues and pull requests named by GitHub URLs in a text.
pub fn urls_in(text: &str) -> Vec<(String, u64)> {
    text.split_whitespace().filter_map(parse_url).collect()
}

pub fn parse_url(word: &str) -> Option<(String, u64)> {
    let rest = word.strip_prefix("https://github.com/")?;
    let parts: Vec<&str> = rest.split(['/', '#', '?']).collect();
    let [owner, name, kind, number, ..] = parts.as_slice() else {
        return None;
    };
    if !matches!(*kind, "issues" | "pull") {
        return None;
    }
    let slug = git::github_slug(&format!("https://github.com/{owner}/{name}"))?;
    Some((slug, number.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_links_to_issues_and_pulls() {
        assert_eq!(
            urls_in(
                "see https://github.com/me/app/issues/42 and https://github.com/me/app/pull/7#discussion_r1"
            ),
            vec![("me/app".into(), 42), ("me/app".into(), 7)]
        );
        assert!(urls_in("https://github.com/me/app/tree/main").is_empty());
    }

    #[test]
    fn a_notification_leads_to_its_page() {
        let read = |kind: &str, url: Value| {
            parse_notification(&json!({
                "id": "1", "unread": true, "reason": "mention",
                "updated_at": "2026-12-25T00:00:00Z",
                "repository": { "full_name": "me/app" },
                "subject": { "type": kind, "title": "T", "url": url },
            }))
        };
        let api = "https://api.github.com/repos/me/app";
        let pull = read("PullRequest", json!(format!("{api}/pulls/7")));
        assert_eq!(pull.url, "https://github.com/me/app/pull/7");
        assert_eq!(
            (pull.number, pull.kind()),
            (Some(7), Some(ItemKind::PullRequest))
        );
        let issue = read("Issue", json!(format!("{api}/issues/8")));
        assert_eq!(issue.url, "https://github.com/me/app/issues/8");
        // The number of a release is its own, not that of an issue.
        let release = read("Release", json!(format!("{api}/releases/9")));
        assert_eq!((release.number, release.kind()), (None, None));
        let checks = read("CheckSuite", Value::Null);
        assert_eq!(checks.url, "https://github.com/me/app/actions");
    }

    #[test]
    fn notes_every_face_in_an_answer() {
        let person =
            |login: &str| json!({ "login": login, "avatar_url": format!("https://x/{login}") });
        let mut faces = HashMap::new();
        let answer = json!([{ "user": person("a"), "assignees": [person("b[bot]")] }]);
        find_faces(&answer, &mut faces);
        assert_eq!(faces["a"], "https://x/a");
        assert_eq!(faces["b[bot]"], "https://x/b[bot]");
    }

    #[test]
    fn waits_for_every_check_before_failing() {
        let check = |state| Check {
            id: 1,
            name: String::new(),
            state,
            seconds: None,
            log: None,
            url: None,
        };
        assert_eq!(combine(&[]), CiState::None);
        assert_eq!(
            combine(&[check(CiState::Failed), check(CiState::Running)]),
            CiState::Running
        );
        assert_eq!(
            combine(&[check(CiState::Failed), check(CiState::Passed)]),
            CiState::Failed
        );
        assert_eq!(combine(&[check(CiState::Passed)]), CiState::Passed);
    }

    #[test]
    fn keeps_the_log_that_leads_to_the_error() {
        let log = "2026-12-25T00:00:00.0Z ##[group]Run cargo test\n2026-12-25T00:00:01.0Z assertion failed\n\
                   2026-12-25T00:00:02.0Z ##[error]Process completed with exit code 101.\n2026-12-25T00:00:03.0Z Post job";
        assert_eq!(
            failure_lines(log),
            "assertion failed\nProcess completed with exit code 101."
        );
    }

    #[test]
    fn reviewers_stand_where_they_last_said() {
        let review = |id: u64, who: &str, state: &str| {
            json!({ "id": id, "user": { "login": who }, "state": state,
                    "submitted_at": "2026-12-25T00:00:00Z" })
        };
        let reviews = [
            review(1, "ann", "CHANGES_REQUESTED"),
            review(2, "bob", "COMMENTED"),
            review(3, "ann", "APPROVED"),
            review(4, "ann", "COMMENTED"),
            review(5, "me", "COMMENTED"),
            review(6, "cat", "CHANGES_REQUESTED"),
            review(7, "me", "PENDING"),
        ];
        let raw = json!({
            "requested_reviewers": [{ "login": "cat" }, { "login": "dan" }],
            "requested_teams": [{ "name": "core" }],
        });
        let reviews: Vec<Review> = reviews.iter().filter_map(parse_review).collect();
        assert_eq!(reviews.len(), 6);
        assert_eq!(reviews[0].id, "review-1");
        let detail = PullDetail {
            repo: "me/app".into(),
            number: 1,
            head_ref: String::new(),
            head_sha: String::new(),
            base_ref: String::new(),
            additions: 0,
            deletions: 0,
            mergeable: None,
            behind: false,
            review: String::new(),
            reviews,
            requested: requested(&raw),
            files: vec![],
            checks: vec![],
            comments: vec![],
            synced_at: 0,
        };
        assert_eq!(
            detail.reviewers("me"),
            [
                ("ann", Verdict::Approved),
                ("bob", Verdict::Commented),
                ("cat", Verdict::Waiting),
                ("dan", Verdict::Waiting),
                ("@core", Verdict::Waiting),
            ]
        );
    }

    #[test]
    fn the_latest_review_of_each_person_counts() {
        let review = |who: &str, state: &str| json!({ "user": { "login": who }, "state": state });
        assert_eq!(
            review_state(&[review("a", "CHANGES_REQUESTED"), review("a", "APPROVED")]),
            "Approved"
        );
        assert_eq!(review_state(&[review("a", "COMMENTED")]), "Not reviewed");
    }
}
