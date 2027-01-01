use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use corra_proto::Project;
use corra_proto::reply::{BranchPr, ChecksSummary, GithubRepo};
use reqwest::header::{ETAG, IF_NONE_MATCH};
use serde_json::{Value, json};

use crate::hub::{Hub, HubRef};
use crate::providers::http::spelled;

const ANSWERS_BYTES: usize = 4 << 20;
const PER_PAGE: usize = 100;
const MOST_PAGES: usize = 30;
const READS_WITHIN: Duration = Duration::from_secs(30);
const CHANGES_WITHIN: Duration = Duration::from_secs(60);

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
}

fn late(e: reqwest::Error, within: Duration) -> anyhow::Error {
    if e.is_timeout() && !e.is_connect() {
        return anyhow!("GitHub didn't answer within {}", spelled(within));
    }
    e.into()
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

    pub async fn of(hub: &'a Hub, repo: String) -> Result<Self> {
        let api = Api::new(hub).await?;
        Ok(Gh { api, repo })
    }

    pub async fn new(hub: &'a Hub, project: &Project, input: &Value) -> Result<Self> {
        Self::of(hub, repo_of(project, input)?).await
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

    pub(crate) async fn all(&self, path: &str, key: Option<&str>) -> Result<Vec<Value>> {
        let mut out = vec![];
        for page in 1..=MOST_PAGES {
            let items = self.page(path, key, page).await?;
            let last = items.len() < PER_PAGE;
            out.extend(items);
            if last {
                break;
            }
        }
        Ok(out)
    }
}

fn repo_of(project: &Project, input: &Value) -> Result<String> {
    let own: Vec<&str> = project
        .repos
        .iter()
        .filter_map(|r| r.github.as_deref())
        .collect();
    let Some(want) = input["repo"].as_str() else {
        return match own.as_slice() {
            [one] => Ok((*one).to_string()),
            [] => bail!("this project has no GitHub repos; say which one as owner/name"),
            _ => bail!("say which repo: {}", own.join(", ")),
        };
    };
    let named = |r: &&str| {
        r.eq_ignore_ascii_case(want)
            || r.rsplit('/')
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case(want))
    };
    if let Some(own) = own.iter().copied().find(named) {
        return Ok(own.to_string());
    }
    if full_name(want).is_none() {
        bail!(
            "{want} isn't one of this project's repos ({}); give another one as owner/name",
            own.join(", ")
        );
    }
    Ok(want.to_string())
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

fn text(input: &Value, key: &str) -> Result<String> {
    input[key]
        .as_str()
        .map(String::from)
        .ok_or_else(|| anyhow!("{key} is required"))
}

pub async fn checks(hub: &HubRef, project: &Project, input: &Value) -> Result<Value> {
    let gh = Gh::new(hub, project, input).await?;
    checks_summary(&gh, &text(input, "ref")?).await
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
    let Ok(gh) = Gh::new(hub, project, &input).await else {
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
