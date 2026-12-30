use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use corra_proto::runner::AgentLaunch;
use corra_proto::{AgentKind, HarnessInfo, HarnessProtocol, Subagent};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::process::Command;

use super::Harness;
use super::SessionCtx;
use super::acp::{ASKED, AcpAgent, ChildNotice, ChildUpdate, Retry, SCRIPT, ScriptCall};
use super::updates::{
    MAX_DOWNLOAD, PART, Places, Release, avx2, expose, fetch_checked, musl, npm_download,
    npm_latest, try_binary, unpack_one,
};
use super::{Listed, Loaded, Titled, Wanted};
use corra_proto::reply::FoundSession;

mod asks;
mod database;
mod events;
mod lists;
mod native;
mod past;
mod permissions;
mod saved;
mod server;
mod sign_in;
#[cfg(test)]
mod tests;
mod tools;

pub struct Opencode;

impl Harness for Opencode {
    fn kind(&self) -> AgentKind {
        AgentKind::Opencode
    }

    fn program(&self) -> &'static str {
        "opencode"
    }

    fn own(&self, places: &Places) -> PathBuf {
        places.opencode_bin()
    }

    fn ensure_installed(&'static self, say: super::Say) -> BoxFuture<'static, Result<()>> {
        Box::pin(async move { install(say).await.map(drop) })
    }

    fn skills_folder(&self) -> Option<PathBuf> {
        Some(crate::paths::home().join(".agents/skills"))
    }

    fn session_base(&self, _cwd: &Path) -> PathBuf {
        store_dir()
    }

    fn session_files(&self, _cwd: &Path, session: &str) -> Vec<PathBuf> {
        saved::export_dir(&store_dir(), session)
            .map(|dir| saved::export_file(&dir, session))
            .into_iter()
            .collect()
    }

    fn history(&self, _cwd: &Path, _session: &str) -> Vec<PathBuf> {
        let folder = database::folder();
        ["opencode.db", "opencode.db-wal"]
            .into_iter()
            .filter_map(|f| Some(folder.as_ref()?.join(f)))
            .filter(|p| p.is_file())
            .collect()
    }

    fn export_dir(&self, session: &str) -> Option<PathBuf> {
        saved::export_dir(&store_dir(), session)
    }

    fn export_session(
        &'static self,
        cwd: PathBuf,
        session: String,
        _files: Vec<PathBuf>,
    ) -> BoxFuture<'static, Result<Vec<PathBuf>>> {
        Box::pin(async move {
            let (Some(bin), Some(dir)) = (installed(), saved::export_dir(&store_dir(), &session))
            else {
                return Ok(vec![]);
            };
            cli(&bin, &cwd).export(&session, &dir).await
        })
    }

    fn run(&'static self, ctx: SessionCtx) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let running: BoxFuture<'static, ()> = match installed() {
                Some(bin) if has_api(&bin).await => Box::pin(native::run(ctx, bin)),
                _ => Box::pin(super::acp::run(ctx, self)),
            };
            running.await;
        })
    }

    fn sessions(
        &'static self,
        launch: AgentLaunch,
        _tokens: Option<crate::agent_token::Client>,
    ) -> BoxFuture<'static, Result<Vec<FoundSession>>> {
        Box::pin(async move {
            let bin = install(Box::new(drop)).await?;
            if !has_api(&bin).await {
                return super::acp::found::list(self, launch).await;
            }
            let ctx = past::alone(launch, &crate::paths::home());
            past::sessions(&serve(&ctx, &bin)?).await
        })
    }

    fn bring_in(&'static self, wanted: Wanted) -> BoxFuture<'static, Result<Loaded>> {
        Box::pin(async move {
            let bin = install(Box::new(drop)).await?;
            if !has_api(&bin).await {
                return super::acp::found::load(self, wanted).await;
            }
            let ctx = past::alone(wanted.launch.clone(), &crate::paths::home());
            past::load(&serve(&ctx, &bin)?, wanted).await
        })
    }

    fn title(
        &'static self,
        prompt: String,
        launch: AgentLaunch,
        _tokens: Option<crate::agent_token::Client>,
    ) -> BoxFuture<'static, Result<Titled>> {
        Box::pin(super::acp::titled::title(self, prompt, launch))
    }

    fn choices(
        &'static self,
        launch: AgentLaunch,
        _tokens: Option<crate::agent_token::Client>,
    ) -> BoxFuture<'static, Result<Listed>> {
        Box::pin(async move {
            let bin = install(Box::new(drop)).await?;
            if !has_api(&bin).await {
                return super::acp::titled::choices(self, launch).await;
            }
            let scratch = super::title::Scratch::new()?;
            let ctx = past::alone(launch, scratch.path());
            native::choices(&ctx, &bin).await
        })
    }

    fn pin(&self) -> &'static str {
        "CORRA_OPENCODE_BIN"
    }

    fn latest<'a>(
        &'a self,
        client: &'a reqwest::Client,
        places: &'a Places,
    ) -> BoxFuture<'a, Result<Release>> {
        Box::pin(latest(client, places))
    }

    fn update<'a>(
        &'a self,
        client: &'a reqwest::Client,
        places: &'a Places,
        release: &'a Release,
    ) -> BoxFuture<'a, Result<String>> {
        Box::pin(update(client, places, release))
    }

    fn own_update(&self) -> &'static [&'static str] {
        &["upgrade"]
    }

    fn install_dirs(&self, places: &Places) -> Vec<PathBuf> {
        vec![places.opencode_dir()]
    }
}

impl AcpAgent for Opencode {
    fn harness(&self) -> HarnessInfo {
        HarnessInfo {
            protocol: HarnessProtocol::Acp,
            supports_fork_at_turn: false,
            supports_rewind: false,
            supports_stop_task: false,
            ..HarnessInfo::of(AgentKind::Opencode)
        }
    }

    fn shares_process(&self) -> bool {
        true
    }

    fn trusts_session_cost(&self) -> bool {
        false
    }

    fn session_ready(&self, ctx: &SessionCtx, session: &str) {
        remember_session(ctx, session);
    }

    fn install<'a>(&'a self, ctx: &'a SessionCtx) -> BoxFuture<'a, Result<PathBuf>> {
        Box::pin(install(ctx.out.saying()))
    }

    fn reopen<'a>(&'a self, ctx: &'a SessionCtx, bin: &'a Path) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let sessions = [
                ctx.spec.resume_session.as_deref(),
                ctx.spec.fork_of.as_ref().map(|f| f.session.as_str()),
            ];
            for session in sessions.into_iter().flatten() {
                let Some(dir) = saved::export_dir(&store_dir(), session) else {
                    continue;
                };
                if let Err(e) = cli(bin, &ctx.cwd).import(session, &dir).await {
                    tracing::warn!("{e:#}");
                }
            }
        })
    }

    fn args(&self, cmd: &mut Command, _ctx: &SessionCtx, _bypass: bool) {
        cmd.arg("acp").env("OPENCODE_DISABLE_AUTOUPDATE", "1");
    }

    fn env(&self, cmd: &mut Command, ctx: &SessionCtx) {
        context(cmd, ctx, true);
    }

    fn output_leaves_out_thinking(&self) -> bool {
        true
    }

    fn signed_out(&self) -> String {
        SIGN_IN.into()
    }

    fn sign_in_refused(&self) -> String {
        REFUSED.into()
    }

    fn subagent(&self, name: &str, input: &Value) -> Option<Subagent> {
        subagent(name, input)
    }

    fn child_of(&self, u: &Value) -> Option<(String, Option<String>)> {
        let c = &u["_meta"][CHILD];
        Some((
            c["id"].as_str()?.to_string(),
            c["title"].as_str().map(String::from),
        ))
    }

    fn backgrounded(&self, u: &Value) -> Option<String> {
        backgrounded(u)
    }

    fn left_running(&self, u: &Value) -> Option<u32> {
        let meta = &u["rawOutput"]["metadata"];
        if meta["status"] != "running" || !meta["shellID"].is_string() {
            return None;
        }
        meta["pid"].as_u64()?.try_into().ok()
    }

    fn left_env(&self, session: &str) -> String {
        format!("OPENCODE_SESSION_ID={session}")
    }

    fn known_as(&self, name: &str) -> Option<&'static str> {
        match name {
            "execute" => Some(SCRIPT),
            "question" => Some(ASKED),
            _ => None,
        }
    }

    fn script_calls(&self, u: &Value) -> Vec<ScriptCall> {
        let calls = u["rawOutput"]["metadata"]["toolCalls"].as_array();
        calls
            .into_iter()
            .flatten()
            .filter_map(script_call)
            .collect()
    }

    fn retry(&self, u: &Value) -> Option<Retry> {
        let retry = u["_meta"].get(RETRY)?;
        if retry.is_null() {
            return Some(Retry::Over);
        }
        let error = retry["error"]["message"].as_str().unwrap_or("no answer");
        Some(Retry::Waits {
            attempt: retry["attempt"].as_u64().unwrap_or(0),
            until: retry["nextRetryAt"]
                .as_str()
                .and_then(super::antigravity::parse_rfc3339_ms),
            error: error.lines().next().unwrap_or_default().trim().to_string(),
        })
    }

    fn child_update(&self, method: &str, params: &Value) -> Option<ChildNotice> {
        (method == CHILD_UPDATE)
            .then(|| child_update(params))
            .flatten()
    }

    fn client_meta(&self) -> Option<Value> {
        Some(json!({ "opencode/child-session-updates": true }))
    }

    fn untitled(&self, title: &str) -> bool {
        let t = title.trim();
        t.is_empty() || t.starts_with("New session - ")
    }
}

const SIGN_IN: &str = "OpenCode has no key for this model's provider: add an OpenCode, Anthropic, OpenAI or Gemini API key in Settings › Accounts, or pick a free model. A paired computer that keeps its own logins needs the key added there, or the hub's agent logins turned on for it in Settings › Machines.";

const REFUSED: &str = "OpenCode couldn't sign in to this model's provider: check its key in Settings › Accounts, or pick a free model.";

const CHILD: &str = "opencode/child-session";

const RETRY: &str = "opencode/retry";

const CHILD_UPDATE: &str = "opencode/session/child_update";

const CONFIG: &str = "OPENCODE_CONFIG_CONTENT";

const NO_WATCHERS: &str = "OPENCODE_DISABLE_FILEWATCHER";

const SPARE_WATCHERS: usize = 16;

pub fn installed() -> Option<PathBuf> {
    Opencode.installed()
}

async fn has_api(bin: &Path) -> bool {
    let bin = bin.to_path_buf();
    let said = tokio::task::spawn_blocking(move || {
        super::updates::installed_version(&bin, super::updates::RUN_WAIT)
    });
    match said.await {
        Ok(version) => version.is_some_and(|v| major(&v) >= 2),
        Err(e) => {
            tracing::warn!("couldn't ask OpenCode for its version: {e}");
            false
        }
    }
}

fn major(version: &str) -> u32 {
    let number = version.trim_start_matches(|c: char| !c.is_ascii_digit());
    let first = number.split('.').next().unwrap_or_default();
    first.parse().unwrap_or(0)
}

fn serve(ctx: &SessionCtx, bin: &Path) -> Result<server::Link> {
    let key = super::acp::process_key(AgentKind::Opencode, ctx);
    let part = || uuid::Uuid::now_v7().simple().to_string();
    let password = part() + &part();
    let mut cmd = Command::new(bin);
    cmd.args(["serve", "--stdio", "--port", "0"])
        .current_dir(&ctx.cwd)
        .env_remove("CORRA_TOKEN")
        .env_remove("CORRA_TOKEN_FILE")
        .env("OPENCODE_DISABLE_AUTOUPDATE", "1");
    for (k, v) in &ctx.spec.agent_env {
        cmd.env(k, v);
    }
    super::session_env_with_thread(&mut cmd, ctx, None);
    context(&mut cmd, ctx, false);
    server::attach(key, &ctx.cwd, password, move |password| {
        cmd.env(server::PASSWORD, password);
        if !watchers_left() {
            tracing::warn!(
                "this machine is almost out of file watchers, so OpenCode starts without them"
            );
            cmd.env(NO_WATCHERS, "1");
        }
        super::child::JsonlChild::spawn_again(&mut cmd, "opencode serve", "opencode", None)
    })
}

#[cfg(target_os = "linux")]
fn watchers_left() -> bool {
    use std::os::fd::{FromRawFd, OwnedFd};
    let spare = std::iter::repeat_with(|| unsafe { libc::inotify_init1(libc::IN_CLOEXEC) })
        .take(SPARE_WATCHERS)
        .take_while(|fd| *fd >= 0)
        .map(|fd| unsafe { OwnedFd::from_raw_fd(fd) });
    spare.collect::<Vec<_>>().len() == SPARE_WATCHERS
}

#[cfg(not(target_os = "linux"))]
fn watchers_left() -> bool {
    true
}

async fn install(say: super::Say) -> Result<PathBuf> {
    if let Some(p) = installed() {
        return Ok(p);
    }
    let places = super::updates::Places::here(false);
    let client = super::updates::client();
    let release = latest(&client, &places).await?;
    say(format!(
        "Installing OpenCode {} on this machine.",
        release.version
    ));
    install_missing(&client, &places, &release).await
}

struct Given {
    compact_off: bool,
    plan_asks: bool,
}

fn with_instructions(existing: Option<&str>, file: &str, given: &Given) -> Option<String> {
    let mut config = match existing.map(str::trim).filter(|s| !s.is_empty()) {
        None => json!({}),
        Some(s) => serde_json::from_str::<Value>(s)
            .ok()
            .filter(Value::is_object)?,
    };
    match config.get_mut("instructions") {
        Some(Value::Array(list)) => list.push(json!(file)),
        None | Some(Value::Null) => config["instructions"] = json!([file]),
        Some(_) => return None,
    }
    if given.compact_off {
        set(&mut config, &["compaction", "auto"], json!(false));
    }
    if given.plan_asks {
        let bash = ["agent", "plan", "permission", "bash"];
        set(&mut config, &bash, json!("ask"));
    }
    Some(config.to_string())
}

fn set(config: &mut Value, at: &[&str], value: Value) {
    let Some((key, rest)) = at.split_first() else {
        *config = value;
        return;
    };
    if !config.is_object() {
        *config = json!({});
    }
    set(&mut config[*key], rest, value);
}

fn context_path(ctx: &SessionCtx, content: &str) -> PathBuf {
    use sha2::{Digest, Sha256};
    let scope = match ctx.spec.project {
        Some(p) => p.to_string(),
        None => ctx.cwd.to_string_lossy().into_owned(),
    };
    let mut h = Sha256::new();
    h.update(scope.as_bytes());
    h.update([0]);
    h.update(content.as_bytes());
    let sum = h.finalize();
    let key: String = sum.iter().map(|b| format!("{b:02x}")).collect();
    super::updates::Places::here(false).opencode_context(&key)
}

fn prune_old_context(dir: &Path, keep: &Path) {
    let cutoff = std::time::Duration::from_secs(7 * 24 * 60 * 60);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p == keep {
            continue;
        }
        let stale = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > cutoff);
        if stale && let Err(e) = std::fs::remove_file(&p) {
            tracing::debug!("couldn't remove old OpenCode context {}: {e}", p.display());
        }
    }
}

fn context(cmd: &mut Command, ctx: &SessionCtx, plan_asks: bool) {
    let content = crate::agents::context_for_many_threads(ctx);
    let path = context_path(ctx, &content);
    let written = path
        .parent()
        .map(std::fs::create_dir_all)
        .unwrap_or(Ok(()))
        .and_then(|_| {
            let part = path.with_extension(format!("{}.part", uuid::Uuid::now_v7()));
            std::fs::write(&part, &content).and_then(|_| std::fs::rename(&part, &path))
        });
    if let Err(e) = written {
        tracing::warn!("couldn't write OpenCode's Corra context: {e}");
        return;
    }
    if let Some(dir) = path.parent() {
        prune_old_context(dir, &path);
    }
    let existing = ctx
        .spec
        .agent_env
        .iter()
        .rev()
        .find(|(k, _)| k == CONFIG)
        .map(|(_, v)| v.clone())
        .or_else(|| std::env::var(CONFIG).ok());
    let compact_off = ctx
        .spec
        .agent_env
        .iter()
        .any(|(k, v)| k == corra_proto::AUTO_COMPACT_VAR && v == "off");
    let given = Given {
        compact_off,
        plan_asks,
    };
    match with_instructions(existing.as_deref(), &path.to_string_lossy(), &given) {
        Some(config) => {
            cmd.env(CONFIG, config);
        }
        None => {
            tracing::warn!("{CONFIG} isn't a JSON object, so OpenCode runs without Corra's context")
        }
    }
    git_wrapper(cmd, ctx);
}

fn session_file(session: &str) -> Option<PathBuf> {
    let plain = !session.is_empty()
        && session
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    plain.then(|| {
        super::updates::Places::here(false)
            .opencode_sessions()
            .join(session)
    })
}

fn remember_session(ctx: &SessionCtx, session: &str) {
    let Some(path) = session_file(session) else {
        return;
    };
    let written = path
        .parent()
        .map(std::fs::create_dir_all)
        .unwrap_or(Ok(()))
        .and_then(|_| std::fs::write(&path, ctx.spec.thread.to_string()));
    if let Err(e) = written {
        tracing::warn!("couldn't remember OpenCode's session thread: {e}");
    }
}

const GIT_WRAPPER: &str = "#!/bin/sh\nif [ -n \"$OPENCODE_SESSION_ID\" ] && [ -n \"$CORRA_OPENCODE_GIT_KEY\" ] && [ -d \"$CORRA_OPENCODE_THREADS\" ]; then\n  f=\"$CORRA_OPENCODE_THREADS/$OPENCODE_SESSION_ID\"\n  if [ -f \"$f\" ]; then\n    tid=$(cat \"$f\")\n    if [ -n \"$tid\" ]; then\n      n=\"${GIT_CONFIG_COUNT:-0}\"\n      export \"GIT_CONFIG_KEY_$n=$CORRA_OPENCODE_GIT_KEY\"\n      export \"GIT_CONFIG_VALUE_$n=X-Corra-Thread: $tid\"\n      export GIT_CONFIG_COUNT=$((n + 1))\n    fi\n  fi\nfi\nexec \"$CORRA_OPENCODE_GIT\" \"$@\"\n";

fn git_wrapper(cmd: &mut Command, ctx: &SessionCtx) {
    let Some(key) = crate::git::thread_header_key(&ctx.hub_url, ctx.git_proxy.as_deref()) else {
        return;
    };
    let Some(real_git) = super::on_path("git") else {
        return;
    };
    let places = super::updates::Places::here(false);
    let script = places.opencode_git();
    if script == real_git {
        return;
    }
    if std::fs::read_to_string(&script).ok().as_deref() != Some(GIT_WRAPPER) {
        let written = script
            .parent()
            .map(std::fs::create_dir_all)
            .unwrap_or(Ok(()))
            .and_then(|_| {
                use std::os::unix::fs::PermissionsExt;
                let temp = script.with_extension(format!("{}.part", uuid::Uuid::now_v7()));
                std::fs::write(&temp, GIT_WRAPPER)?;
                std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o755))?;
                std::fs::rename(&temp, &script)
            });
        if let Err(e) = written {
            tracing::warn!("couldn't install OpenCode's git helper: {e}");
            return;
        }
    }
    let Some(dir) = script.parent() else {
        return;
    };
    let old = cmd
        .as_std()
        .get_envs()
        .find_map(|(k, v)| (k == "PATH").then(|| v.map(std::ffi::OsString::from)))
        .flatten()
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    let paths = std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(&old));
    if let Ok(path) = std::env::join_paths(paths) {
        cmd.env("PATH", path);
    }
    cmd.env("CORRA_OPENCODE_GIT", &real_git)
        .env("CORRA_OPENCODE_GIT_KEY", key)
        .env("CORRA_OPENCODE_THREADS", places.opencode_sessions());
}

fn cli(bin: &Path, cwd: &Path) -> saved::Cli {
    saved::Cli {
        bin: bin.to_path_buf(),
        cwd: cwd.to_path_buf(),
        databases: database::folder(),
        waits: saved::WAITS,
    }
}

fn store_dir() -> PathBuf {
    crate::paths::home().join(".local/share/opencode")
}

fn subagent(name: &str, input: &Value) -> Option<Subagent> {
    if !matches!(name, "subagent" | "task") {
        return None;
    }
    let s = |k: &str| {
        input[k]
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(String::from)
    };
    Some(Subagent {
        description: s("description").unwrap_or_else(|| "Subagent".into()),
        prompt: s("prompt").unwrap_or_default(),
        kind: s("subagent_type").or_else(|| s("agent")),
        model: s("model"),
        effort: None,
        background: false,
        session: None,
    })
}

fn script_call(call: &Value) -> Option<ScriptCall> {
    let tool = call["tool"].as_str()?;
    let mut input = call["input"].clone();
    let name = match tool {
        "shell" => "Bash".to_string(),
        "read" => "Read".into(),
        "edit" => "Edit".into(),
        "write" => "Write".into(),
        "glob" => "Glob".into(),
        "grep" => "Grep".into(),
        "fetch" => "WebFetch".into(),
        "websearch" => "WebSearch".into(),
        other => other.to_string(),
    };
    for (theirs, ours) in [
        ("path", "file_path"),
        ("oldString", "old_string"),
        ("newString", "new_string"),
    ] {
        if matches!(name.as_str(), "Read" | "Edit" | "Write")
            && let Some(v) = input.get(theirs).cloned()
        {
            input[ours] = v;
        }
    }
    Some(ScriptCall {
        name,
        input,
        failed: call["status"] != "completed",
    })
}

fn backgrounded(u: &Value) -> Option<String> {
    let meta = &u["rawOutput"]["metadata"];
    if meta["status"] != "running" {
        return None;
    }
    meta["sessionID"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(String::from)
}

fn child_update(params: &Value) -> Option<ChildNotice> {
    let child = params["childSessionId"].as_str()?.to_string();
    let title = params["title"].as_str().map(String::from);
    let what = match params["type"].as_str()? {
        "update" => ChildUpdate::Update(params["update"].clone()),
        "status" => match params["status"].as_str()? {
            "created" | "running" => ChildUpdate::Running,
            "completed" => ChildUpdate::Ended { failed: false },
            _ => ChildUpdate::Ended { failed: true },
        },
        _ => return None,
    };
    Some(ChildNotice { child, title, what })
}

const PACKAGE: &str = "@opencode/cli";

static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn target() -> Result<String> {
    let os = match std::env::consts::OS {
        "linux" => "linux",
        "macos" => "darwin",
        o => bail!("OpenCode has no build for {o}"),
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        a => bail!("OpenCode has no build for {a}"),
    };
    let mut target = format!("{os}-{arch}");
    if os == "linux" && arch == "x64" && !avx2() {
        target.push_str("-baseline");
    }
    if os == "linux" && musl() {
        target.push_str("-musl");
    }
    Ok(target)
}

async fn latest(client: &reqwest::Client, places: &Places) -> Result<Release> {
    let version = npm_latest(client, places, PACKAGE).await?;
    let package = format!("{PACKAGE}-{}", target()?);
    let download = Some(npm_download(client, places, &package, &version).await?);
    Ok(Release { version, download })
}

async fn update(client: &reqwest::Client, places: &Places, rel: &Release) -> Result<String> {
    let _one = INSTALL.lock().await;
    put(client, places, rel).await
}

async fn install_missing(
    client: &reqwest::Client,
    places: &Places,
    rel: &Release,
) -> Result<PathBuf> {
    let _one = INSTALL.lock().await;
    if !places.opencode_bin().is_file() {
        put(client, places, rel).await?;
    }
    Ok(places.opencode_bin())
}

async fn put(client: &reqwest::Client, places: &Places, rel: &Release) -> Result<String> {
    let Some(d) = &rel.download else {
        bail!("the OpenCode release has no download");
    };
    let dir = places.opencode_dir();
    tokio::fs::create_dir_all(&dir).await?;
    let archive = dir.join(format!("opencode.tgz.{PART}"));
    fetch_checked::<sha2::Sha512>(client, &d.url, &archive, MAX_DOWNLOAD, &d.sha512).await?;
    let part = dir.join(format!("opencode.{PART}"));
    unpack_one(&archive, &part, "OpenCode", |p| {
        p == Path::new("package/bin/opencode")
    })
    .await?;
    let reported = try_binary(&part).await?;
    tokio::fs::rename(&part, places.opencode_bin()).await?;
    expose(places, "opencode", &places.opencode_bin());
    Ok(reported)
}

#[cfg(test)]
mod config_tests {
    use super::*;
    use sha2::Digest;

    use crate::agents::updates::{hex, sha512_of_integrity};

    #[test]
    fn corra_s_context_joins_any_opencode_config_the_project_already_sets() {
        let file = "/home/me/context/t1.md";
        let given = |compact_off, plan_asks| Given {
            compact_off,
            plan_asks,
        };
        assert_eq!(
            with_instructions(None, file, &given(false, false)).as_deref(),
            Some(r#"{"instructions":["/home/me/context/t1.md"]}"#)
        );
        let theirs = r#"{"model":"anthropic/claude-sonnet-5-5","instructions":["AGENTS.local.md"],"agent":{"plan":{"model":"x/y","permission":{"bash":{"*":"allow"}}}}}"#;
        let merged: Value = serde_json::from_str(
            &with_instructions(Some(theirs), file, &given(true, true)).unwrap(),
        )
        .unwrap();
        assert_eq!(merged["model"], "anthropic/claude-sonnet-5-5");
        assert_eq!(merged["instructions"], json!(["AGENTS.local.md", file]));
        assert_eq!(merged["compaction"], json!({ "auto": false }));
        assert_eq!(
            merged["agent"]["plan"],
            json!({ "model": "x/y", "permission": { "bash": "ask" } })
        );
        assert_eq!(
            with_instructions(Some("not json"), file, &given(false, true)),
            None
        );
        assert_eq!(
            with_instructions(Some(r#"{"instructions":"x"}"#), file, &given(false, false)),
            None
        );
    }

    #[test]
    fn an_npm_integrity_becomes_the_sha512_it_names() {
        let sum = sha2::Sha512::digest(b"opencode");
        let b64 = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(sum)
        };
        assert_eq!(
            sha512_of_integrity(&format!("sha1-abc sha512-{b64}")).as_deref(),
            Some(hex(&sum).as_str())
        );
        assert_eq!(sha512_of_integrity("sha1-abc"), None);
        assert_eq!(sha512_of_integrity("sha512-bm90IDY0IGJ5dGVz"), None);
    }
}

#[cfg(test)]
mod context_tests {
    use super::*;
    use corra_proto::*;
    use tokio::sync::mpsc;

    fn ctx(
        project: ProjectId,
        thread: ThreadId,
        cwd: &str,
        extra: &str,
        rules: &str,
    ) -> SessionCtx {
        let (hub, _) = mpsc::unbounded_channel();
        let (out, _) = mpsc::unbounded_channel();
        let (_, cmds) = mpsc::unbounded_channel();
        SessionCtx {
            baseline: Default::default(),
            pulls: Default::default(),
            tokens: None,
            hub_url: String::new(),
            git_token: String::new(),
            git_proxy: None,
            managed: false,
            hub,
            sync: None,
            spec: StartSpec {
                thread,
                project: Some(project),
                agent: AgentKind::Opencode,
                cwd: cwd.into(),
                extra_dirs: vec![extra.into()],
                resume_session: None,
                settings: AgentSettings::default(),
                next_seq: 1,
                tools: vec![],
                repos: vec![],
                agent_env: vec![],
                account: None,
                resume_at: None,
                fork_of: None,
                context: Some("Corra runtime for this thread:\n- Project: demo.\n".into()),
                shared: Some(SharedSession {
                    rules: "Be plain.".into(),
                    ..Default::default()
                }),
                rules: rules.into(),
                github_sign_in: false,
                images: Default::default(),
                agent_version: None,
                handoff: None,
            },
            cwd: cwd.into(),
            extra_dirs: vec![extra.into()],
            out: crate::agents::session::Out::new(out),
            cmds,
            initial: None,
        }
    }

    #[test]
    fn threads_sharing_a_process_share_a_context_that_names_no_threads_folders() {
        let project = new_id();
        let a = ctx(project, new_id(), "/tmp/a", "/tmp/up-a", "Run tests.");
        let same = ctx(project, new_id(), "/tmp/a", "/tmp/up-a", "Run tests.");
        let b = ctx(project, new_id(), "/tmp/b", "/tmp/up-b", "Run tests.");
        let other_project = ctx(new_id(), new_id(), "/tmp/a", "/tmp/up-a", "Run tests.");
        let other_rules = ctx(project, new_id(), "/tmp/a", "/tmp/up-a", "Push freely.");
        let words = crate::agents::context_for_many_threads;
        let path = |ctx: &SessionCtx| context_path(ctx, &words(ctx));
        assert_eq!(path(&a), path(&same));
        assert_eq!(path(&a), path(&b));
        assert_ne!(path(&a), path(&other_project));
        assert_ne!(path(&a), path(&other_rules));
        let text = words(&a);
        assert!(!text.contains("/tmp/"), "{text}");
        assert!(text.contains("Be plain."), "{text}");
        assert!(text.contains("Run tests."), "{text}");
    }
}
