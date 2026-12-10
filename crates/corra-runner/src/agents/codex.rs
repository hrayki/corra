use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use corra_proto::{AgentKind, NoticeLevel};
use futures_util::future::BoxFuture;
use tokio::process::Command;

use super::Harness;
use super::SessionCtx;
use super::acp::AcpAgent;
use super::updates::{
    Found, NPM_WAIT, PART, Places, RUN_WAIT, Release, discard, expose, installed_version,
    npm_latest, parse_version, point, prune_dirs,
};

pub struct Codex;

impl Harness for Codex {
    fn kind(&self) -> AgentKind {
        AgentKind::Codex
    }

    fn installed(&self) -> Option<PathBuf> {
        installed()
    }

    fn skills_folder(&self) -> Option<PathBuf> {
        Some(crate::paths::home().join(".agents/skills"))
    }

    fn session_base(&self, _cwd: &Path) -> PathBuf {
        store_dir()
    }

    fn session_files(&self, _cwd: &Path, session: &str) -> Vec<PathBuf> {
        session_files(session)
    }

    fn run(&'static self, ctx: SessionCtx) -> BoxFuture<'static, ()> {
        Box::pin(super::acp::run(ctx, self))
    }

    fn owns(&self, places: &Places, found: &Found) -> bool {
        owns(places, found)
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
        _client: &'a reqwest::Client,
        places: &'a Places,
        release: &'a Release,
    ) -> BoxFuture<'a, Result<String>> {
        Box::pin(update(places, &release.version))
    }

    fn install_dirs(&self, places: &Places) -> Vec<PathBuf> {
        vec![places.codex_root()]
    }
}

impl AcpAgent for Codex {
    fn program(&self) -> &'static str {
        "codex-acp"
    }

    fn install<'a>(&'a self, ctx: &'a SessionCtx) -> BoxFuture<'a, Result<PathBuf>> {
        Box::pin(install(ctx))
    }

    fn args(&self, cmd: &mut Command, _ctx: &SessionCtx, _bypass: bool) {
        cmd.env("NO_BROWSER", "1");
    }

    fn env(&self, cmd: &mut Command, ctx: &SessionCtx) {
        let Some(s) = &ctx.spec.shared else { return };
        let existing = ctx
            .spec
            .agent_env
            .iter()
            .rev()
            .find(|(k, _)| k == CONFIG)
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var(CONFIG).ok());
        match with_shared(existing.as_deref(), s) {
            Some(config) => {
                cmd.env(CONFIG, config);
            }
            None => tracing::warn!(
                "{CONFIG} isn't a JSON object, so Codex runs without the shared agent settings"
            ),
        }
    }

    fn bypass_mode(&self) -> Option<&'static str> {
        Some("agent-full-access")
    }

    fn auth_method(&self, ctx: &SessionCtx) -> Option<&'static str> {
        if given(ctx, &[TOKEN]) {
            return None;
        }
        given(ctx, &KEYS).then_some("api-key")
    }

    fn signed_out(&self) -> String {
        SIGN_IN.into()
    }

    fn sign_in_refused(&self) -> String {
        REFUSED.into()
    }
}

const CONFIG: &str = "CODEX_CONFIG";

fn with_shared(existing: Option<&str>, s: &corra_proto::SharedSession) -> Option<String> {
    let mut config = match existing.map(str::trim).filter(|s| !s.is_empty()) {
        None => serde_json::json!({}),
        Some(e) => serde_json::from_str::<serde_json::Value>(e)
            .ok()
            .filter(serde_json::Value::is_object)?,
    };
    let mut set = |table: &str, key: &str, value: serde_json::Value| {
        if !config[table].is_object() {
            config[table] = serde_json::json!({});
        }
        config[table][key] = value;
    };
    set("features", "memories", s.memory.into());
    if !s.telemetry {
        set("analytics", "enabled", false.into());
        set("feedback", "enabled", false.into());
        set("otel", "metrics_exporter", "none".into());
    }
    Some(config.to_string())
}

pub const NO_NPM: &str = "Codex installs with npm, and npm isn't on this machine. Install Node.js there, or install Codex's ACP server yourself with `npm install -g @agentclientprotocol/codex-acp`.";

const SIGN_IN: &str = "Codex needs a sign-in on this machine: add an OpenAI API key or a Codex access token in Settings › Keys, or run `codex login --device-auth` there.";

const REFUSED: &str = "Codex couldn't sign in to OpenAI: check the OpenAI API key or Codex access token in Settings › Keys, or run `codex login --device-auth` on this machine.";

const KEYS: [&str; 2] = ["CODEX_API_KEY", "OPENAI_API_KEY"];

const TOKEN: &str = "CODEX_ACCESS_TOKEN";

pub fn installed() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CORRA_CODEX_ACP_BIN") {
        return Some(PathBuf::from(p));
    }
    let own = super::updates::Places::here(false).codex_bin();
    if own.is_file() {
        return Some(own);
    }
    super::on_path("codex-acp")
}

async fn install(ctx: &SessionCtx) -> Result<PathBuf> {
    if let Some(p) = installed() {
        return Ok(p);
    }
    let places = super::updates::Places::here(false);
    let version = latest(&super::updates::client(), &places).await?.version;
    ctx.out.notice(
        NoticeLevel::Info,
        format!("Installing Codex {version} on this machine."),
    );
    install_missing(&places, &version).await
}

fn given(ctx: &SessionCtx, names: &[&str]) -> bool {
    ctx.spec
        .agent_env
        .iter()
        .any(|(k, v)| names.contains(&k.as_str()) && !v.is_empty())
        || names
            .iter()
            .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
}

fn store_dir() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::paths::home().join(".codex"))
}

fn session_files(session: &str) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut stack = vec![store_dir().join("sessions")];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.contains(session))
            {
                out.push(p);
            }
        }
    }
    out
}

const PACKAGE: &str = "@agentclientprotocol/codex-acp";

static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn owns(places: &Places, found: &Found) -> bool {
    found
        .bin(AgentKind::Codex)
        .is_some_and(|p| *p == places.codex_bin())
}

async fn latest(client: &reqwest::Client, places: &Places) -> Result<Release> {
    Ok(Release {
        version: npm_latest(client, places, PACKAGE).await?,
        download: None,
    })
}

async fn update(places: &Places, version: &str) -> Result<String> {
    let _one = INSTALL.lock().await;
    put(places, version).await
}

async fn install_missing(places: &Places, version: &str) -> Result<PathBuf> {
    let _one = INSTALL.lock().await;
    if !places.codex_bin().is_file() {
        put(places, version).await?;
    }
    Ok(places.codex_bin())
}

fn last_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or_default()
        .chars()
        .take(300)
        .collect()
}

async fn put(places: &Places, version: &str) -> Result<String> {
    if parse_version(version).as_deref() != Some(version) {
        bail!("Codex's release didn't name a version");
    }
    let npm = crate::agents::on_path("npm").ok_or_else(|| anyhow!(NO_NPM))?;
    let root = places.codex_root();
    tokio::fs::create_dir_all(&root).await?;
    let part = root.join(format!("{version}.{PART}"));
    if let Err(e) = tokio::fs::remove_dir_all(&part).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::debug!("couldn't remove {}: {e}", part.display());
    }
    let mut cmd = tokio::process::Command::new(npm);
    cmd.arg("install")
        .arg("--prefix")
        .arg(&part)
        .args(["--no-audit", "--no-fund", "--omit=dev", "--loglevel=error"])
        .arg(format!("{PACKAGE}@{version}"))
        .env_remove("CORRA_TOKEN")
        .env_remove("CORRA_TOKEN_FILE")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let ran = tokio::time::timeout(NPM_WAIT, cmd.output()).await;
    let fail = |e: anyhow::Error| {
        discard(std::fs::remove_dir_all(&part), &part);
        Err(e)
    };
    let out = match ran {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return fail(anyhow!("couldn't run npm: {e}")),
        Err(_) => return fail(anyhow!("npm took over 30 minutes")),
    };
    if !out.status.success() {
        return fail(anyhow!(
            "npm couldn't install Codex: {}",
            last_line(&out.stderr)
        ));
    }
    let bin = part.join("node_modules/.bin/codex-acp");
    let reported = tokio::task::spawn_blocking(move || installed_version(&bin, RUN_WAIT))
        .await
        .ok()
        .flatten();
    let Some(reported) = reported else {
        return fail(anyhow!("the new Codex doesn't run on this machine"));
    };
    let dest = root.join(version);
    if dest.exists() {
        tokio::fs::remove_dir_all(&dest).await?;
    }
    tokio::fs::rename(&part, &dest).await?;
    let before = std::fs::read_link(places.codex_current()).ok();
    point(&places.codex_current(), Path::new(version))?;
    expose(
        places,
        "codex",
        &places.codex_current().join("node_modules/.bin/codex"),
    );
    let mut keep = vec![PathBuf::from(version)];
    keep.extend(before);
    prune_dirs(&root, &keep);
    Ok(reported)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn the_shared_settings_join_any_codex_config_already_given() {
        let off = corra_proto::SharedSession::default();
        let theirs =
            r#"{"model":"gpt-5.5","features":{"web_search":true},"otel":{"exporter":"none"}}"#;
        let merged: Value =
            serde_json::from_str(&with_shared(Some(theirs), &off).unwrap()).unwrap();
        assert_eq!(merged["model"], "gpt-5.5");
        assert_eq!(
            merged["features"],
            json!({ "web_search": true, "memories": false })
        );
        assert_eq!(merged["analytics"]["enabled"], false);
        assert_eq!(merged["feedback"]["enabled"], false);
        assert_eq!(
            merged["otel"],
            json!({ "exporter": "none", "metrics_exporter": "none" })
        );

        let on = corra_proto::SharedSession {
            memory: true,
            telemetry: true,
            ..off
        };
        let mine: Value = serde_json::from_str(&with_shared(None, &on).unwrap()).unwrap();
        assert_eq!(mine, json!({ "features": { "memories": true } }));
        assert_eq!(with_shared(Some("[1]"), &on), None);
    }
}
