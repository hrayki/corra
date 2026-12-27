use anyhow::{Result, anyhow, bail};
use corra_proto::Project;
use corra_proto::reply::{BranchPr, ChecksSummary, GithubRepo};
use reqwest::header::{ETAG, IF_NONE_MATCH};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::hub::{Hub, HubRef};

const ANSWERS_BYTES: usize = 4 << 20;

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
    ) -> Result<reqwest::Response> {
        let build = |token: &str| {
            let mut rb = self
                .hub
                .http()
                .request(method.clone(), self.url(path))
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
        let r = build(&token).send().await?;
        if r.status() != reqwest::StatusCode::UNAUTHORIZED {
            return Ok(r);
        }
        let fresh = crate::github_auth::token_after_rejected(self.hub, &token).await?;
        *self.token.lock().unwrap() = fresh.clone();
        Ok(build(&fresh).send().await?)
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
        let r = self.request(method, path, body, etag).await?;
        let status = r.status();
        if status == reqwest::StatusCode::NOT_MODIFIED
            && let Some((_, text)) = &known
        {
            return Ok(serde_json::from_str(text)?);
        }
        let etag = r.headers().get(ETAG).and_then(|v| v.to_str().ok());
        let etag = etag.filter(|_| reads && status.is_success());
        let etag = etag.map(String::from);
        let text = r.text().await?;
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

    pub async fn text(&self, path: &str) -> Result<String> {
        let r = self.request(reqwest::Method::GET, path, None, None).await?;
        if !r.status().is_success() {
            bail!("GitHub answered {}", r.status());
        }
        Ok(r.text().await?)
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

    pub async fn text(&self, path: &str) -> Result<String> {
        self.api.text(&self.path(path)).await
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
        .or_else(|| {
            input[key]
                .as_str()
                .and_then(|s| s.trim_start_matches('#').parse().ok())
        })
        .ok_or_else(|| anyhow!("{key} is required"))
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
        "github.list" if input["what"].as_str() == Some("issues") => {
            let state = input["state"].as_str().unwrap_or("open");
            let v = gh
                .get(&format!("/issues?state={state}&per_page=30"))
                .await?;
            Ok(json!(v
                .as_array()
                .map(|a| a
                    .iter()
                    .filter(|i| i["pull_request"].is_null())
                    .map(|i| json!({ "number": i["number"], "title": i["title"], "state": i["state"], "labels": i["labels"].as_array().map(|l| l.iter().map(|x| x["name"].clone()).collect::<Vec<_>>()), "url": i["html_url"] }))
                    .collect::<Vec<_>>())
                .unwrap_or_default()))
        }
        "github.list" => {
            let state = input["state"].as_str().unwrap_or("open");
            let v = gh.get(&format!("/pulls?state={state}&per_page=30")).await?;
            Ok(json!(
                v.as_array()
                    .map(|a| a.iter().map(pr_brief).collect::<Vec<_>>())
                    .unwrap_or_default()
            ))
        }
        "github.view" => {
            let n = num(input, "number")?;
            let i = gh.get(&format!("/issues/{n}")).await?;
            if i["pull_request"].is_null() {
                let comments = gh
                    .get(&format!("/issues/{n}/comments?per_page=50"))
                    .await
                    .unwrap_or(json!([]));
                return Ok(json!({
                    "number": i["number"], "title": i["title"], "state": i["state"], "body": i["body"], "author": i["user"]["login"], "url": i["html_url"],
                    "comments": comments.as_array().map(|a| a.iter().map(|c| json!({ "by": c["user"]["login"], "body": c["body"] })).collect::<Vec<_>>()),
                }));
            }
            let p = gh.get(&format!("/pulls/{n}")).await?;
            let sha = p["head"]["sha"].as_str().unwrap_or_default().to_string();
            let checks = checks_summary(&gh, &sha).await.unwrap_or(Value::Null);
            let reviews = gh
                .get(&format!("/pulls/{n}/reviews?per_page=50"))
                .await
                .unwrap_or(json!([]));
            let comments = gh
                .get(&format!("/issues/{n}/comments?per_page=50"))
                .await
                .unwrap_or(json!([]));
            let review_comments = gh
                .get(&format!("/pulls/{n}/comments?per_page=50"))
                .await
                .unwrap_or(json!([]));
            let mut out = pr_brief(&p);
            out["body"] = p["body"].clone();
            out["mergeable"] = p["mergeable"].clone();
            out["mergeable_state"] = p["mergeable_state"].clone();
            out["additions"] = p["additions"].clone();
            out["deletions"] = p["deletions"].clone();
            out["changed_files"] = p["changed_files"].clone();
            out["head_sha"] = json!(sha);
            out["checks"] = checks;
            out["reviews"] = json!(reviews
                .as_array()
                .map(|a| a.iter().map(|r| json!({ "by": r["user"]["login"], "state": r["state"], "body": r["body"] })).collect::<Vec<_>>())
                .unwrap_or_default());
            out["comments"] = json!(comments
                .as_array()
                .map(|a| a.iter().map(|c| json!({ "by": c["user"]["login"], "body": c["body"], "at": c["created_at"] })).collect::<Vec<_>>())
                .unwrap_or_default());
            out["review_comments"] = json!(
                review_comments
                    .as_array()
                    .map(|a| a.iter().map(review_comment).collect::<Vec<_>>())
                    .unwrap_or_default()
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
            let c = gh
                .post(
                    &format!("/issues/{n}/comments"),
                    json!({ "body": text(input, "body")? }),
                )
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
                .get(&format!("/actions/runs/{run}/jobs?per_page=50"))
                .await?;
            let mut out = vec![];
            for j in jobs["jobs"].as_array().cloned().unwrap_or_default() {
                let failed = j["conclusion"] == "failure" || j["conclusion"] == "timed_out";
                if !failed && !input["all"].as_bool().unwrap_or(false) {
                    continue;
                }
                let id = j["id"].as_u64().unwrap_or(0);
                let log = gh
                    .text(&format!("/actions/jobs/{id}/logs"))
                    .await
                    .unwrap_or_else(|e| format!("(no log: {e})"));
                let lines: Vec<&str> = log.lines().collect();
                let tail = lines[lines.len().saturating_sub(300)..].join("\n");
                out.push(
                    json!({ "job": j["name"], "conclusion": j["conclusion"], "log_tail": tail }),
                );
            }
            if out.is_empty() {
                return Ok(
                    json!({ "message": "no failed jobs in this run", "jobs": jobs["jobs"].as_array().map(|a| a.iter().map(|j| json!({"name": j["name"], "status": j["status"], "conclusion": j["conclusion"]})).collect::<Vec<_>>()) }),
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

pub(crate) async fn checks_summary(gh: &Gh<'_>, r: &str) -> Result<Value> {
    if r.is_empty() || r.split('/').any(|p| p == ".." || p == ".") {
        bail!("that isn't a branch, tag or commit");
    }
    let v = gh
        .get(&format!(
            "/commits/{}/check-runs?per_page=100",
            path_part(r)
        ))
        .await?;
    let runs: Vec<Value> = v["check_runs"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|c| {
                    let run_id = c["details_url"]
                        .as_str()
                        .and_then(|u| u.split("/runs/").nth(1))
                        .and_then(|s| s.split('/').next())
                        .and_then(|s| s.parse::<u64>().ok());
                    json!({ "name": c["name"], "status": c["status"], "conclusion": c["conclusion"], "run_id": run_id })
                })
                .collect()
        })
        .unwrap_or_default();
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
    let Some((owner, repo)) = name.split_once('/') else {
        return Ok(None);
    };
    if !repo_name(owner) || !repo_name(repo) {
        return Ok(None);
    }
    let r = Api::new(hub)
        .await?
        .request(
            reqwest::Method::GET,
            &format!("/repos/{owner}/{repo}"),
            None,
            None,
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
