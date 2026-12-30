use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::Project;
use corra_proto::reply::{BranchPr, ChecksSummary, GithubRepo};
use futures_util::StreamExt;
use reqwest::header::{ETAG, IF_NONE_MATCH};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::hub::{Hub, HubRef};
use crate::providers::http::spelled;

const ANSWERS_BYTES: usize = 4 << 20;
const PER_PAGE: usize = 100;
const MOST_PAGES: usize = 30;
const LISTED: usize = 30;
const COMMENTS: usize = 50;
const LOG_LINES: usize = 300;
const LOG_KEPT: usize = 1 << 20;
const LOGS_AT_ONCE: usize = 4;
const READS_WITHIN: Duration = Duration::from_secs(30);
const CHANGES_WITHIN: Duration = Duration::from_secs(60);
const LOG_WITHIN: Duration = Duration::from_secs(5 * 60);

struct Answer {
    url: String,
    etag: String,
    text: std::sync::Arc<str>,
}

#[derive(Default)]
pub struct Answers(std::sync::Mutex<std::collections::VecDeque<Answer>>);

impl Answers {
    fn known(&self, url: &str) -> Option<(String, std::sync::Arc<str>)> {
        let mut all = self.0.lock().unwrap();
        let at = all.iter().position(|a| a.url == url)?;
        let answer = all.remove(at)?;
        let found = (answer.etag.clone(), answer.text.clone());
        all.push_back(answer);
        Some(found)
    }

    fn keep(&self, url: String, etag: String, text: &str) {
        let mut all = self.0.lock().unwrap();
        all.retain(|a| a.url != url);
        all.push_back(Answer {
            url,
            etag,
            text: text.into(),
        });
        let mut bytes: usize = all.iter().map(|a| a.text.len()).sum();
        while bytes > ANSWERS_BYTES {
            bytes -= all.pop_front().map_or(bytes, |a| a.text.len());
        }
    }

    pub(crate) fn forget(&self) {
        self.0.lock().unwrap().clear();
    }
}

pub struct Api<'a> {
    hub: &'a Hub,
    token: std::sync::Mutex<String>,
}

impl<'a> Api<'a> {
    pub async fn new(hub: &'a Hub) -> Result<Self> {
        Ok(Api {
            hub,
            token: std::sync::Mutex::new(crate::github_auth::token(hub).await?),
        })
    }

    fn url(&self, path: &str) -> String {
        if path.starts_with("https://") || path.starts_with("http://") {
            path.to_string()
        } else {
            format!("{}{path}", self.hub.github_api())
        }
    }

    async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        etag: Option<&str>,
        within: Duration,
    ) -> Result<reqwest::Response> {
        let build = |token: &str| {
            let mut rb = self
                .hub
                .http()
                .request(method.clone(), self.url(path))
                .timeout(within)
                .bearer_auth(token)
                .header("user-agent", "corra")
                .header("accept", "application/vnd.github+json")
                .header("x-github-api-version", "2022-11-28");
            if let Some(etag) = etag {
                rb = rb.header(IF_NONE_MATCH, etag);
            }
            match body {
                Some(b) => rb.json(b),
                None => rb,
            }
        };
        let token = self.token.lock().unwrap().clone();
        let r = build(&token).send().await.map_err(|e| late(e, within))?;
        if r.status() != reqwest::StatusCode::UNAUTHORIZED {
            return Ok(r);
        }
        let fresh = crate::github_auth::token_after_rejected(self.hub, &token).await?;
        *self.token.lock().unwrap() = fresh.clone();
        build(&fresh).send().await.map_err(|e| late(e, within))
    }

    pub async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value> {
        let answers = self.hub.github_answers();
        let reads = method == reqwest::Method::GET;
        let known = reads.then(|| answers.known(&self.url(path))).flatten();
        let etag = known.as_ref().map(|(etag, _)| etag.as_str());
        let within = if reads { READS_WITHIN } else { CHANGES_WITHIN };
        let r = self.request(method, path, body, etag, within).await?;
        let status = r.status();
        if status == reqwest::StatusCode::NOT_MODIFIED
            && let Some((_, text)) = &known
        {
            return Ok(serde_json::from_str(text)?);
        }
        let etag = r.headers().get(ETAG).and_then(|v| v.to_str().ok());
        let etag = etag.filter(|_| reads && status.is_success());
        let etag = etag.map(String::from);
        let text = r.text().await.map_err(|e| late(e, within))?;
        if let Some(etag) = etag {
            answers.keep(self.url(path), etag, &text);
        }
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::String(text));
        if !status.is_success() {
            let msg = v["message"]
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| v.to_string());
            let errors = v["errors"]
                .as_array()
                .map(|e| format!(" ({})", Value::Array(e.clone())))
                .unwrap_or_default();
            bail!("GitHub answered {status}: {msg}{errors}");
        }
        Ok(v)
    }

    async fn tail(&self, path: &str) -> Result<String> {
        let get = reqwest::Method::GET;
        let mut r = self.request(get, path, None, None, LOG_WITHIN).await?;
        if !r.status().is_success() {
            bail!("GitHub answered {}", r.status());
        }
        let mut tail = Tail::default();
        while let Some(chunk) = r.chunk().await.map_err(|e| late(e, LOG_WITHIN))? {
            tail.push(&chunk);
        }
        Ok(tail.lines())
    }
}

fn late(e: reqwest::Error, within: Duration) -> anyhow::Error {
    if e.is_timeout() && !e.is_connect() {
        return anyhow!("GitHub didn't answer within {}", spelled(within));
    }
    e.into()
}

#[derive(Default)]
struct Tail {
    kept: Vec<u8>,
    cut: bool,
}

impl Tail {
    fn push(&mut self, chunk: &[u8]) {
        self.kept.extend_from_slice(chunk);
        if self.kept.len() > 2 * LOG_KEPT {
            self.kept.drain(..self.kept.len() - LOG_KEPT);
            self.cut = true;
        }
    }

    fn lines(&self) -> String {
        let text = String::from_utf8_lossy(&self.kept);
        let lines: Vec<&str> = text.lines().skip(usize::from(self.cut)).collect();
        let last = &lines[lines.len().saturating_sub(LOG_LINES)..];
        last.iter().map(|l| plain(l)).collect::<Vec<_>>().join("\n")
    }
}

pub struct Gh<'a> {
    api: Api<'a>,
    repo: String,
}

type PrKey = (String, String);

#[derive(Default)]
pub struct PrCache(
    std::sync::Mutex<std::collections::HashMap<PrKey, (std::time::Instant, Option<BranchPr>)>>,
);

impl PrCache {
    pub(crate) fn fresh(&self, key: &PrKey) -> Option<Option<BranchPr>> {
        self.0
            .lock()
            .unwrap()
            .get(key)
            .filter(|(at, _)| at.elapsed() < PR_CACHE_TTL)
            .map(|(_, v)| v.clone())
    }

    pub(crate) fn keep(&self, key: (String, String), v: Option<BranchPr>) {
        let mut kept = self.0.lock().unwrap();
        kept.retain(|_, (at, _)| at.elapsed() < PR_CACHE_TTL);
        kept.insert(key, (std::time::Instant::now(), v));
    }
}

impl<'a> Gh<'a> {
    pub fn repo(&self) -> &str {
        &self.repo
    }

    pub async fn new(hub: &'a Hub, repos: &Repos<'_>, input: &Value) -> Result<Self> {
        let repo = repos.pick(input)?.0;
        Ok(Gh {
            api: Api::new(hub).await?,
            repo,
        })
    }

    fn path(&self, path: &str) -> String {
        if path.starts_with("https://") {
            path.to_string()
        } else {
            format!("/repos/{}{path}", self.repo)
        }
    }

    pub async fn get(&self, path: &str) -> Result<Value> {
        self.api
            .call(reqwest::Method::GET, &self.path(path), None)
            .await
    }

    async fn page(&self, path: &str, key: Option<&str>, page: usize) -> Result<Vec<Value>> {
        let and = if path.contains('?') { '&' } else { '?' };
        let mut v = self
            .get(&format!("{path}{and}per_page={PER_PAGE}&page={page}"))
            .await?;
        let list = match key {
            Some(key) => v[key].take(),
            None => v,
        };
        let Value::Array(items) = list else {
            bail!("GitHub didn't answer with a list");
        };
        Ok(items)
    }

    async fn first(
        &self,
        path: &str,
        key: Option<&str>,
        most: usize,
        keep: impl Fn(&Value) -> bool,
    ) -> Result<Vec<Value>> {
        let mut out = vec![];
        for page in 1..=MOST_PAGES {
            let items = self.page(path, key, page).await?;
            let last = items.len() < PER_PAGE;
            out.extend(items.into_iter().filter(&keep));
            if last || out.len() >= most {
                break;
            }
        }
        Ok(out)
    }

    pub(crate) async fn all(&self, path: &str, key: Option<&str>) -> Result<Vec<Value>> {
        self.first(path, key, usize::MAX, |_| true).await
    }

    async fn newest(&self, path: &str, total: usize) -> Result<Vec<Value>> {
        let last = total.div_ceil(PER_PAGE).max(1);
        let mut out = self.page(path, None, last).await?;
        if out.len() < COMMENTS && last > 1 {
            let mut before = self.page(path, None, last - 1).await?;
            before.append(&mut out);
            out = before;
        }
        Ok(out)
    }

    pub async fn post(&self, path: &str, body: Value) -> Result<Value> {
        self.api
            .call(reqwest::Method::POST, &self.path(path), Some(&body))
            .await
    }

    pub async fn patch(&self, path: &str, body: Value) -> Result<Value> {
        self.api
            .call(reqwest::Method::PATCH, &self.path(path), Some(&body))
            .await
    }

    pub async fn put(&self, path: &str, body: Value) -> Result<Value> {
        self.api
            .call(reqwest::Method::PUT, &self.path(path), Some(&body))
            .await
    }

    async fn tail(&self, path: &str) -> Result<String> {
        self.api.tail(&self.path(path)).await
    }
}

pub struct Repos<'a> {
    own: Vec<&'a str>,
    lent: Vec<String>,
}

impl<'a> Repos<'a> {
    pub fn of(project: &'a Project, lent: Vec<String>) -> Self {
        Repos {
            own: project
                .repos
                .iter()
                .filter_map(|r| r.github.as_deref())
                .collect(),
            lent,
        }
    }

    pub fn pick(&self, input: &Value) -> Result<(String, bool)> {
        let lent = || self.lent.iter().map(String::as_str);
        let all = || self.own.iter().copied().chain(lent());
        let Some(want) = input["repo"].as_str() else {
            let mut lent = lent();
            return Ok(match (self.own.as_slice(), lent.next(), lent.next()) {
                ([one], ..) => ((*one).to_string(), false),
                ([], Some(one), None) => (one.to_string(), true),
                ([], None, _) => bail!("this project has no GitHub repos"),
                _ => bail!("say which repo: {}", all().collect::<Vec<_>>().join(", ")),
            });
        };
        let named = |r: &&str| {
            r.eq_ignore_ascii_case(want)
                || r.rsplit('/')
                    .next()
                    .is_some_and(|n| n.eq_ignore_ascii_case(want))
        };
        if let Some(own) = self.own.iter().copied().find(named) {
            return Ok((own.to_string(), false));
        }
        match lent().find(named) {
            Some(lent) => Ok((lent.to_string(), true)),
            None => bail!(
                "{want} isn't one of this project's repos ({})",
                all().collect::<Vec<_>>().join(", ")
            ),
        }
    }
}

pub fn full_name(given: &str) -> Option<&str> {
    let (owner, name) = given.split_once('/')?;
    (repo_name(owner) && repo_name(name)).then_some(name)
}

fn repo_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

pub async fn create_repo(hub: &HubRef, project: &Project, input: &Value) -> Result<Value> {
    let name = text(input, "name")?.trim().to_string();
    if !repo_name(&name) {
        bail!("a repo name may use letters, digits, '-', '_' and '.'");
    }
    if let Some(r) = project
        .repos
        .iter()
        .find(|r| r.name.eq_ignore_ascii_case(&name))
    {
        bail!(
            "this project already has a repo called {} ({})",
            r.name,
            r.github.as_deref().unwrap_or("not on GitHub")
        );
    }
    let org = input["org"]
        .as_str()
        .map(str::trim)
        .filter(|o| !o.is_empty());
    let mut body = json!({ "name": name, "private": input["private"].as_bool().unwrap_or(true) });
    if let Some(d) = input["description"].as_str() {
        body["description"] = json!(d);
    }
    let path = match org {
        Some(o) => format!("/orgs/{}/repos", path_part(o)),
        None => "/user/repos".to_string(),
    };
    let api = Api::new(hub).await?;
    let made = api.call(reqwest::Method::POST, &path, Some(&body)).await?;
    let full = made["full_name"]
        .as_str()
        .ok_or_else(|| anyhow!("GitHub didn't say what the new repo is called"))?
        .to_string();
    let (p, attached) = hub.attach_repo(project.id, &full).await?;
    let cloned = match attached {
        Some(m) => match hub.prepare_setup(&p, m).await {
            Ok(()) => Some(format!(
                "{}/{}",
                crate::hub::Hub::project_cwd(&p),
                full.rsplit('/').next().unwrap_or(&full)
            )),
            Err(e) => {
                tracing::warn!(repo = %full, "couldn't clone the new repo: {e:#}");
                None
            }
        },
        None => None,
    };
    Ok(json!({
        "repo": full,
        "url": made["html_url"],
        "private": made["private"],
        "default_branch": made["default_branch"],
        "cloned_to": cloned,
    }))
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(12)]
}

#[derive(Serialize, Deserialize)]
pub struct MergeAsked {
    repo: String,
    number: u64,
    title: String,
    head: String,
    sha: String,
    base: String,
    method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commit_title: Option<String>,
}

impl MergeAsked {
    fn body(&self) -> Value {
        let mut body = merge_body(&self.method, self.commit_title.as_deref());
        body["sha"] = json!(self.sha);
        body
    }
}

fn merge_method(input: &Value) -> &str {
    input["method"].as_str().unwrap_or("squash")
}

fn merge_body(method: &str, commit_title: Option<&str>) -> Value {
    let mut body = json!({ "merge_method": method });
    if let Some(t) = commit_title {
        body["commit_title"] = json!(t);
    }
    body
}

fn merged(r: &Value) -> Value {
    json!({ "merged": r["merged"], "sha": r["sha"], "message": r["message"] })
}

pub async fn merge_request(hub: &HubRef, repos: &Repos<'_>, input: &Value) -> Result<MergeAsked> {
    let gh = Gh::new(hub, repos, input).await?;
    let n = num(input, "number")?;
    let pr = gh.get(&format!("/pulls/{n}")).await?;
    if pr["merged_at"].is_string() {
        bail!("pull request #{n} is already merged");
    }
    if pr["state"] != "open" {
        bail!("pull request #{n} is closed");
    }
    let said = |v: &Value, what: &str| {
        v.as_str()
            .map(String::from)
            .ok_or_else(|| anyhow!("GitHub didn't say {what} pull request #{n}"))
    };
    Ok(MergeAsked {
        repo: gh.repo().to_string(),
        number: n,
        title: said(&pr["title"], "the title of")?,
        head: said(&pr["head"]["ref"], "the branch of")?,
        sha: said(&pr["head"]["sha"], "the newest commit of")?,
        base: said(&pr["base"]["ref"], "the base branch of")?,
        method: merge_method(input).to_string(),
        commit_title: input["title"].as_str().map(String::from),
    })
}

pub async fn merge_allowed(hub: &HubRef, repos: &Repos<'_>, asked: &MergeAsked) -> Result<Value> {
    let gh = Gh::new(hub, repos, &json!({ "repo": asked.repo })).await?;
    let n = asked.number;
    let _bases = hub.bases_of(gh.repo()).await;
    let pr = gh.get(&format!("/pulls/{n}")).await?;
    let base = pr["base"]["ref"].as_str().unwrap_or_default();
    if base != asked.base {
        bail!(
            "Not merged: the pull request goes into {base} now, and the user allowed merging it into {}. Ask again so they see where it would go.",
            asked.base
        );
    }
    match gh.put(&format!("/pulls/{n}/merge"), asked.body()).await {
        Ok(r) => Ok(merged(&r)),
        Err(e) if e.to_string().contains("answered 409") => bail!(
            "Not merged: the pull request's branch has new commits since the user allowed the merge of {}. Ask again so they see what would merge now.",
            short(&asked.sha)
        ),
        Err(e) => Err(e),
    }
}

fn pr_brief(p: &Value) -> Value {
    json!({
        "number": p["number"],
        "title": p["title"],
        "state": if p["merged_at"].is_string() { json!("merged") } else { p["state"].clone() },
        "draft": p["draft"],
        "head": p["head"]["ref"],
        "base": p["base"]["ref"],
        "author": p["user"]["login"],
        "url": p["html_url"],
        "updated_at": p["updated_at"],
    })
}

fn review_comment(c: &Value) -> Value {
    let line = if c["line"].is_null() {
        &c["original_line"]
    } else {
        &c["line"]
    };
    let mut out = json!({ "id": c["id"], "by": c["user"]["login"], "path": c["path"], "line": line, "body": c["body"] });
    if !c["in_reply_to_id"].is_null() {
        out["in_reply_to_id"] = c["in_reply_to_id"].clone();
    }
    out
}

fn num(input: &Value, key: &str) -> Result<u64> {
    input[key]
        .as_u64()
        .ok_or_else(|| anyhow!("{key} is required"))
}

fn issue_brief(i: &Value) -> Value {
    let labels: Vec<&Value> = i["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|l| &l["name"])
        .collect();
    json!({ "number": i["number"], "title": i["title"], "state": i["state"], "labels": labels, "url": i["html_url"] })
}

fn listed(key: &str, mut found: Vec<Value>, most: usize, brief: impl Fn(&Value) -> Value) -> Value {
    let more = found.len() > most;
    found.truncate(most);
    let mut out = json!({ key: found.iter().map(brief).collect::<Vec<_>>() });
    if more {
        out["more"] = json!(true);
    }
    out
}

fn show(
    out: &mut Value,
    key: &str,
    found: Result<Vec<Value>>,
    total: Option<usize>,
    brief: impl Fn(&Value) -> Value,
) {
    match found {
        Ok(found) => {
            let total = total.unwrap_or(found.len());
            let shown = &found[found.len().saturating_sub(COMMENTS)..];
            out[key] = shown.iter().map(brief).collect();
            if total > shown.len() {
                out[format!("{key}_left_out")] = json!(total - shown.len());
            }
        }
        Err(e) => out[format!("{key}_error")] = json!(format!("{e:#}")),
    }
}

fn comment(c: &Value) -> Value {
    json!({ "by": c["user"]["login"], "body": c["body"], "at": c["created_at"] })
}

fn total(v: &Value, key: &str) -> usize {
    v[key].as_u64().unwrap_or_default() as usize
}

fn plain(line: &str) -> String {
    let stamped = line.split_once(' ');
    let line = stamped
        .filter(|(stamp, _)| crate::timestamps::parse_rfc3339_ms(stamp).is_some())
        .map_or(line, |(_, rest)| rest);
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
        } else if chars.next() == Some('[') {
            chars.find(|c| ('@'..='~').contains(c));
        }
    }
    out
}

async fn tail_of(gh: &Gh<'_>, job: &Value) -> Value {
    let id = job["id"].as_u64().unwrap_or(0);
    let tail = gh.tail(&format!("/actions/jobs/{id}/logs")).await;
    let tail = tail.unwrap_or_else(|e| format!("(no log: {e})"));
    json!({ "job": job["name"], "conclusion": job["conclusion"], "log_tail": tail })
}

fn text(input: &Value, key: &str) -> Result<String> {
    input[key]
        .as_str()
        .map(String::from)
        .ok_or_else(|| anyhow!("{key} is required"))
}

pub async fn run(hub: &HubRef, repos: &Repos<'_>, action: &str, input: &Value) -> Result<Value> {
    let gh = Gh::new(hub, repos, input).await?;
    match action {
        "github.list" => {
            let state = input["state"].as_str().unwrap_or("open");
            let most = match input["limit"].as_u64() {
                None => LISTED,
                Some(n) => n.clamp(1, PER_PAGE as u64) as usize,
            };
            if input["what"].as_str() == Some("issues") {
                let is_issue = |i: &Value| i["pull_request"].is_null();
                let path = format!("/issues?state={state}");
                let found = gh.first(&path, None, most + 1, is_issue).await?;
                return Ok(listed("issues", found, most, issue_brief));
            }
            let path = format!("/pulls?state={state}");
            let found = gh.first(&path, None, most + 1, |_| true).await?;
            Ok(listed("pulls", found, most, pr_brief))
        }
        "github.view" => {
            let n = num(input, "number")?;
            let i = gh.get(&format!("/issues/{n}")).await?;
            let comments = total(&i, "comments");
            let newest = gh.newest(&format!("/issues/{n}/comments"), comments).await;
            if i["pull_request"].is_null() {
                let mut out = json!({
                    "number": i["number"], "title": i["title"], "state": i["state"], "body": i["body"], "author": i["user"]["login"], "url": i["html_url"],
                });
                show(&mut out, "comments", newest, Some(comments), comment);
                return Ok(out);
            }
            let p = gh.get(&format!("/pulls/{n}")).await?;
            let sha = p["head"]["sha"].as_str().unwrap_or_default().to_string();
            let inline = total(&p, "review_comments");
            let (checks, reviews, review_comments) = tokio::join!(
                checks_summary(&gh, &sha),
                async { gh.all(&format!("/pulls/{n}/reviews"), None).await },
                async { gh.newest(&format!("/pulls/{n}/comments"), inline).await },
            );
            let mut out = pr_brief(&p);
            for key in [
                "body",
                "mergeable",
                "mergeable_state",
                "additions",
                "deletions",
                "changed_files",
            ] {
                out[key] = p[key].clone();
            }
            out["head_sha"] = json!(sha);
            match checks {
                Ok(checks) => out["checks"] = checks,
                Err(e) => out["checks_error"] = json!(format!("{e:#}")),
            }
            show(
                &mut out,
                "reviews",
                reviews,
                None,
                |r| json!({ "by": r["user"]["login"], "state": r["state"], "body": r["body"] }),
            );
            show(&mut out, "comments", newest, Some(comments), comment);
            show(
                &mut out,
                "review_comments",
                review_comments,
                Some(inline),
                review_comment,
            );
            Ok(out)
        }
        "github.pr.create" => {
            let base = match input["base"].as_str() {
                Some(b) => b.to_string(),
                None => gh.get("").await?["default_branch"]
                    .as_str()
                    .unwrap_or("main")
                    .to_string(),
            };
            let p = gh
                .post(
                    "/pulls",
                    json!({
                        "title": text(input, "title")?,
                        "head": text(input, "head")?,
                        "base": base,
                        "body": input["body"].as_str().unwrap_or_default(),
                        "draft": input["draft"].as_bool().unwrap_or(false),
                    }),
                )
                .await?;
            Ok(pr_brief(&p))
        }
        "github.pr.update" => {
            let n = num(input, "number")?;
            let mut body = serde_json::Map::new();
            for k in ["title", "body", "state", "base"] {
                if let Some(v) = input[k].as_str() {
                    body.insert(k.into(), json!(v));
                }
            }
            if body.is_empty() {
                bail!("nothing to change");
            }
            let _bases = hub.bases_of(gh.repo()).await;
            Ok(pr_brief(
                &gh.patch(&format!("/pulls/{n}"), Value::Object(body))
                    .await?,
            ))
        }
        "github.comment" => {
            let n = num(input, "number")?;
            let to = match input["reply_to"].as_u64() {
                Some(comment) => format!("/pulls/{n}/comments/{comment}/replies"),
                None => format!("/issues/{n}/comments"),
            };
            let c = gh
                .post(&to, json!({ "body": text(input, "body")? }))
                .await?;
            Ok(json!({ "url": c["html_url"] }))
        }
        "github.pr.merge" => {
            let n = num(input, "number")?;
            let body = merge_body(merge_method(input), input["title"].as_str());
            Ok(merged(&gh.put(&format!("/pulls/{n}/merge"), body).await?))
        }
        "github.checks" => {
            let r = match input["ref"].as_str() {
                Some(r) => r.to_string(),
                None => bail!("ref is required (a branch, tag or commit)"),
            };
            checks_summary(&gh, &r).await
        }
        "github.run.logs" => {
            let run = num(input, "run_id")?;
            let jobs = gh
                .all(&format!("/actions/runs/{run}/jobs"), Some("jobs"))
                .await?;
            let all = input["all"].as_bool().unwrap_or(false);
            let failed =
                |j: &&Value| all || j["conclusion"] == "failure" || j["conclusion"] == "timed_out";
            let tails: Vec<_> = jobs
                .iter()
                .filter(failed)
                .map(|j| tail_of(&gh, j))
                .collect();
            let out: Vec<Value> = futures_util::stream::iter(tails)
                .buffered(LOGS_AT_ONCE)
                .collect()
                .await;
            if out.is_empty() {
                return Ok(
                    json!({ "message": "no failed jobs in this run", "jobs": jobs.iter().map(|j| json!({"name": j["name"], "status": j["status"], "conclusion": j["conclusion"]})).collect::<Vec<_>>() }),
                );
            }
            Ok(json!(out))
        }
        "github.run.rerun" => {
            let run = num(input, "run_id")?;
            let failed_only = input["failed_only"].as_bool().unwrap_or(true);
            let what = if failed_only {
                "rerun-failed-jobs"
            } else {
                "rerun"
            };
            gh.post(&format!("/actions/runs/{run}/{what}"), json!({}))
                .await?;
            Ok(json!({ "ok": true, "run_id": run, "failed_only": failed_only }))
        }
        "github.issue.create" => {
            let i = gh
                .post("/issues", json!({ "title": text(input, "title")?, "body": input["body"].as_str().unwrap_or_default() }))
                .await?;
            Ok(json!({ "number": i["number"], "url": i["html_url"] }))
        }
        "github.issue.update" => {
            let n = num(input, "number")?;
            let mut body = serde_json::Map::new();
            for (field, key) in [
                ("title", "title"),
                ("body", "body"),
                ("state", "state"),
                ("reason", "state_reason"),
            ] {
                if let Some(v) = input[field].as_str() {
                    body.insert(key.into(), json!(v));
                }
            }
            if body.is_empty() {
                bail!("nothing to change");
            }
            let i = gh
                .patch(&format!("/issues/{n}"), Value::Object(body))
                .await?;
            Ok(issue_brief(&i))
        }
        _ => bail!("unknown tool {action}"),
    }
}

pub(crate) fn path_part(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn from_status(s: &Value) -> Value {
    let (status, conclusion) = match s["state"].as_str() {
        Some("success") => ("completed", Some("success")),
        Some("pending") => ("in_progress", None),
        _ => ("completed", Some("failure")),
    };
    json!({ "name": s["context"], "status": status, "conclusion": conclusion, "url": s["target_url"] })
}

pub(crate) async fn checks_summary(gh: &Gh<'_>, r: &str) -> Result<Value> {
    if r.is_empty() || r.split('/').any(|p| p == ".." || p == ".") {
        bail!("that isn't a branch, tag or commit");
    }
    let commit = format!("/commits/{}", path_part(r));
    let (checks, statuses) = (format!("{commit}/check-runs"), format!("{commit}/status"));
    let (checks, statuses) = tokio::try_join!(
        gh.all(&checks, Some("check_runs")),
        gh.all(&statuses, Some("statuses")),
    )?;
    let runs: Vec<Value> = checks
        .iter()
        .map(|c| {
            let run_id = c["details_url"]
                .as_str()
                .and_then(|u| u.split("/runs/").nth(1))
                .and_then(|s| s.split('/').next())
                .and_then(|s| s.parse::<u64>().ok());
            json!({ "name": c["name"], "status": c["status"], "conclusion": c["conclusion"], "run_id": run_id })
        })
        .chain(statuses.iter().map(from_status))
        .collect();
    let failing = runs
        .iter()
        .filter(|c| {
            matches!(
                c["conclusion"].as_str(),
                Some("failure" | "timed_out" | "cancelled")
            )
        })
        .count();
    let pending = runs.iter().filter(|c| c["status"] != "completed").count();
    Ok(json!({ "total": runs.len(), "failing": failing, "pending": pending, "runs": runs }))
}

const PR_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(60);

pub async fn branch_pr(
    hub: &HubRef,
    project: &Project,
    repo: Option<&str>,
    branch: &str,
) -> Result<Option<BranchPr>> {
    let branch = branch.trim();
    if branch.is_empty() || matches!(branch, "HEAD" | "main" | "master") {
        return Ok(None);
    }
    let input = match repo.filter(|r| !r.is_empty() && *r != ".") {
        Some(r) => json!({ "repo": r }),
        None => json!({}),
    };
    let repos = Repos::of(project, vec![]);
    let Ok(gh) = Gh::new(hub, &repos, &input).await else {
        return Ok(None);
    };
    let cache_key = (gh.repo().to_string(), branch.to_string());
    if let Some(cached) = hub.cached_pr(&cache_key) {
        return Ok(cached);
    }
    let Some((owner, _)) = gh.repo().split_once('/') else {
        return Ok(None);
    };
    let query = format!(
        "/pulls?state=open&head={}:{}&per_page=1",
        path_part(owner),
        path_part(branch)
    );
    let found = match gh.get(&query).await {
        Ok(v) => v.as_array().and_then(|a| a.first()).cloned(),
        Err(_) => None,
    };
    let result = match found {
        Some(p) => Some(open_pr(&gh, &p).await?),
        None => None,
    };
    hub.keep_pr(cache_key, result.clone());
    Ok(result)
}

async fn open_pr(gh: &Gh<'_>, p: &Value) -> Result<BranchPr> {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let sha = p["head"]["sha"].as_str().unwrap_or_default();
    let checks = if sha.is_empty() {
        None
    } else {
        checks_summary(gh, sha)
            .await
            .ok()
            .and_then(|c| serde_json::from_value::<ChecksSummary>(c).ok())
    };
    Ok(BranchPr {
        repo: gh.repo().to_string(),
        number: p["number"]
            .as_u64()
            .ok_or_else(|| anyhow!("GitHub sent a pull request without a number"))?,
        title: text(&p["title"]),
        url: text(&p["html_url"]),
        draft: p["draft"].as_bool().unwrap_or(false),
        state: text(&p["state"]),
        head: text(&p["head"]["ref"]),
        base: text(&p["base"]["ref"]),
        checks,
    })
}

pub struct Reachable {
    pub repo: String,
    pub push: bool,
}

pub async fn reachable(hub: &HubRef, name: &str) -> Result<Option<Reachable>> {
    let name = name.trim_end_matches(".git");
    if full_name(name).is_none() {
        return Ok(None);
    }
    let r = Api::new(hub)
        .await?
        .request(
            reqwest::Method::GET,
            &format!("/repos/{name}"),
            None,
            None,
            READS_WITHIN,
        )
        .await?;
    if matches!(
        r.status(),
        reqwest::StatusCode::NOT_FOUND
            | reqwest::StatusCode::FORBIDDEN
            | reqwest::StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS
    ) {
        return Ok(None);
    }
    if !r.status().is_success() {
        bail!("GitHub answered {}", r.status());
    }
    let found: Value = r.json().await?;
    Ok(found["full_name"].as_str().map(|repo| Reachable {
        repo: repo.to_string(),
        push: found["permissions"]["push"] == true,
    }))
}

pub async fn list_repos(hub: &HubRef) -> Result<Vec<GithubRepo>> {
    let api = Api::new(hub).await?;
    let mut out = vec![];
    for page in 1..=5 {
        let v = api
            .call(
                reqwest::Method::GET,
                &format!("/user/repos?per_page=100&sort=pushed&page={page}"),
                None,
            )
            .await?;
        let page: Vec<GithubRepo> = serde_json::from_value(v)?;
        let full = page.len() == 100;
        out.extend(page);
        if !full {
            break;
        }
    }
    Ok(out)
}
