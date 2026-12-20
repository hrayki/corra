use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use corra_proto::{AgentKind, NoticeLevel, valid_session_id};
use futures_util::future::BoxFuture;
use tokio::process::Command;

use super::Harness;
use super::SessionCtx;
use super::acp::AcpAgent;
use super::updates::{
    Found, NPM_WAIT, PART, Places, RUN_WAIT, Release, discard, expose, installed_version,
    npm_latest, parse_version, point, prune_dirs,
};
use super::{Brought, Env, Titled, Wanted};
use corra_proto::reply::FoundSession;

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

    fn sessions(&'static self, env: Env) -> BoxFuture<'static, Result<Vec<FoundSession>>> {
        Box::pin(super::acp::found::list(self, env))
    }

    fn bring_in(&'static self, wanted: Wanted) -> BoxFuture<'static, Result<Brought>> {
        Box::pin(super::acp::found::load(self, wanted))
    }

    fn title(&'static self, prompt: String, env: Env) -> BoxFuture<'static, Result<Titled>> {
        Box::pin(super::acp::titled::title(self, prompt, env))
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
        let chatgpt = given_var(ctx, CHATGPT).map(|api| ChatgptPlan {
            api,
            command: std::env::current_exe()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| "corra-runner".into()),
            args: crate::agent_token::args(AgentKind::Codex),
        });
        let shared = ctx.spec.shared.as_ref();
        let compact_at =
            given_var(ctx, corra_proto::AUTO_COMPACT_VAR).and_then(|v| v.parse::<u64>().ok());
        if chatgpt.is_some() || shared.is_some() || compact_at.is_some() {
            let made = Made {
                shared,
                chatgpt: chatgpt.as_ref(),
                compact_at,
            };
            let (config, ignored) = with_config(given_var(ctx, CONFIG).as_deref(), &made);
            cmd.env(CONFIG, config);
            if ignored {
                let text = format!(
                    "{CONFIG} isn't a JSON object, so it was ignored. Corra's sign-in, memory and compaction settings were still applied."
                );
                tracing::warn!("{text}");
                ctx.out.notice(NoticeLevel::Warning, text);
            }
        }
        let Some(s) = shared else { return };
        if s.telemetry {
            return;
        }
        let places = super::updates::Places::here(false);
        match without_telemetry(&places, given_var(ctx, PATH_VAR), installed()) {
            Ok((script, codex)) => {
                cmd.env(PATH_VAR, script).env(REAL_CODEX, codex);
            }
            Err(e) => tracing::warn!("Codex runs with its own telemetry settings: {e:#}"),
        }
    }

    fn bypass_mode(&self) -> Option<&'static str> {
        Some("agent-full-access")
    }

    fn auth_method(&self, ctx: &SessionCtx) -> Option<&'static str> {
        if given_var(ctx, CHATGPT).is_some() {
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

const CHATGPT: &str = "CORRA_CHATGPT_API";

const PATH_VAR: &str = "CODEX_PATH";

const REAL_CODEX: &str = "CORRA_CODEX";

const QUIET: &str = "#!/bin/sh\nexec \"$CORRA_CODEX\" \"$@\" -c analytics.enabled=false -c feedback.enabled=false -c 'otel.metrics_exporter=\"none\"'\n";

fn given_var(ctx: &SessionCtx, name: &str) -> Option<String> {
    ctx.spec
        .agent_env
        .iter()
        .rev()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.clone())
        .or_else(|| std::env::var(name).ok())
        .filter(|v| !v.trim().is_empty())
}

struct ChatgptPlan {
    api: String,
    command: String,
    args: Vec<String>,
}

const PROVIDER: &str = "corra-chatgpt";

#[derive(Default)]
struct Made<'a> {
    shared: Option<&'a corra_proto::SharedSession>,
    chatgpt: Option<&'a ChatgptPlan>,
    compact_at: Option<u64>,
}

fn with_config(existing: Option<&str>, made: &Made) -> (String, bool) {
    let (mut config, ignored) = match existing.map(str::trim).filter(|s| !s.is_empty()) {
        None => (serde_json::json!({}), false),
        Some(e) => match serde_json::from_str::<serde_json::Value>(e)
            .ok()
            .filter(serde_json::Value::is_object)
        {
            Some(v) => (v, false),
            None => (serde_json::json!({}), true),
        },
    };
    if let Some(n) = made.compact_at {
        if n > 244_800 && config.get("model_context_window").is_none() {
            let window = n.saturating_mul(10).div_ceil(9).min(872_000);
            config["model_context_window"] = window.into();
            config["model_auto_compact_token_limit"] = n.min(784_800).into();
        } else {
            config["model_auto_compact_token_limit"] = n.into();
        }
    }
    if let Some(s) = made.shared {
        if !config["features"].is_object() {
            config["features"] = serde_json::json!({});
        }
        config["features"]["memories"] = s.memory.into();
    }
    if let Some(plan) = made.chatgpt {
        if !config["features"].is_object() {
            config["features"] = serde_json::json!({});
        }
        config["features"]["multi_agent"] = false.into();
        config["features"]["multi_agent_v2"] = false.into();
        if !config["model_providers"].is_object() {
            config["model_providers"] = serde_json::json!({});
        }
        config["model_provider"] = PROVIDER.into();
        config["model_providers"][PROVIDER] = serde_json::json!({
            "name": "ChatGPT plan",
            "base_url": plan.api,
            "wire_api": "responses",
            "supports_websockets": false,
            "auth": {
                "command": plan.command,
                "args": plan.args,
                "timeout_ms": 30_000,
                "refresh_interval_ms": 300_000,
            },
        });
    }
    (config.to_string(), ignored)
}

fn bundled_codex(acp: &Path) -> Option<PathBuf> {
    let beside = acp.with_file_name("codex");
    if beside.is_file() {
        return Some(beside);
    }
    let package = std::fs::canonicalize(acp)
        .ok()?
        .parent()?
        .parent()?
        .to_path_buf();
    [
        package.join("node_modules/.bin/codex"),
        package.parent()?.parent()?.join(".bin/codex"),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

fn without_telemetry(
    places: &Places,
    chosen: Option<String>,
    acp: Option<PathBuf>,
) -> Result<(PathBuf, PathBuf)> {
    use std::os::unix::fs::PermissionsExt;
    let codex = match chosen {
        Some(p) => PathBuf::from(p),
        None => acp
            .as_deref()
            .and_then(bundled_codex)
            .ok_or_else(|| anyhow!("there's no codex beside codex-acp to start with its flags"))?,
    };
    let script = places.codex_root().join("without-telemetry");
    if std::fs::read_to_string(&script).ok().as_deref() != Some(QUIET) {
        std::fs::create_dir_all(places.codex_root())?;
        let part = script.with_extension("part");
        std::fs::write(&part, QUIET)?;
        std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755))?;
        std::fs::rename(&part, &script)?;
    }
    Ok((script, codex))
}

pub const NO_NPM: &str = "Codex installs with npm, and npm isn't on this machine. Install Node.js there, or install Codex's ACP server yourself with `npm install -g @agentclientprotocol/codex-acp`.";

const SIGN_IN: &str =
    "Codex needs a sign-in: continue with ChatGPT or add an OpenAI API key in Settings → Agents.";

const REFUSED: &str =
    "Codex couldn't sign in to OpenAI: check the OpenAI API key in Settings → Agents.";

const KEYS: [&str; 2] = ["CODEX_API_KEY", "OPENAI_API_KEY"];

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
    if !valid_session_id(session) {
        return vec![];
    }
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
        let theirs = r#"{"model":"gpt-5.5","features":{"web_search":true}}"#;
        let merged: Value = serde_json::from_str(
            &with_config(
                Some(theirs),
                &Made {
                    shared: Some(&off),
                    ..Made::default()
                },
            )
            .0,
        )
        .unwrap();
        assert_eq!(merged["model"], "gpt-5.5");
        assert_eq!(
            merged["features"],
            json!({ "web_search": true, "memories": false })
        );
        let on = corra_proto::SharedSession {
            memory: true,
            ..off
        };
        let mine: Value = serde_json::from_str(
            &with_config(
                None,
                &Made {
                    shared: Some(&on),
                    ..Made::default()
                },
            )
            .0,
        )
        .unwrap();
        assert_eq!(mine, json!({ "features": { "memories": true } }));
        let (kept, ignored) = with_config(
            Some("[1]"),
            &Made {
                shared: Some(&on),
                ..Made::default()
            },
        );
        assert!(ignored);
        assert_eq!(
            serde_json::from_str::<Value>(&kept).unwrap(),
            json!({ "features": { "memories": true } })
        );
        let (_, ignored) = with_config(
            Some("not json"),
            &Made {
                shared: Some(&on),
                ..Made::default()
            },
        );
        assert!(ignored);
        let (_, kept_given) = with_config(
            Some(theirs),
            &Made {
                shared: Some(&on),
                ..Made::default()
            },
        );
        assert!(!kept_given);
    }

    #[test]
    fn a_hub_chatgpt_sign_in_runs_codex_on_a_provider_that_asks_the_runner_for_tokens() {
        let plan = ChatgptPlan {
            api: "https://api.openai.com/v1".into(),
            command: "/usr/local/bin/corra-runner".into(),
            args: vec![
                "agent-token".into(),
                "codex".into(),
                "/run/agent-token.sock".into(),
            ],
        };
        let theirs = r#"{"model_providers":{"other":{"name":"Other"}},"model":"gpt-6"}"#;
        let config: Value = serde_json::from_str(
            &with_config(
                Some(theirs),
                &Made {
                    chatgpt: Some(&plan),
                    compact_at: Some(300_000),
                    ..Made::default()
                },
            )
            .0,
        )
        .unwrap();
        assert_eq!(config["model"], "gpt-6");
        assert_eq!(config["model_auto_compact_token_limit"], 300_000);
        assert_eq!(config["model_context_window"], 333_334);
        assert_eq!(config["features"]["multi_agent"], false);
        assert_eq!(config["features"]["multi_agent_v2"], false);
        let wide: Value = serde_json::from_str(
            &with_config(
                Some(r#"{"model_context_window":272000}"#),
                &Made {
                    compact_at: Some(600_000),
                    ..Made::default()
                },
            )
            .0,
        )
        .unwrap();
        assert_eq!(wide["model_context_window"], 272_000);
        assert_eq!(wide["model_auto_compact_token_limit"], 600_000);
        let raised: Value = serde_json::from_str(
            &with_config(
                None,
                &Made {
                    compact_at: Some(600_000),
                    ..Made::default()
                },
            )
            .0,
        )
        .unwrap();
        assert_eq!(raised["model_context_window"], 666_667);
        assert_eq!(raised["model_auto_compact_token_limit"], 600_000);
        let capped: serde_json::Value = serde_json::from_str(
            &with_config(
                None,
                &Made {
                    compact_at: Some(1_000_000),
                    ..Default::default()
                },
            )
            .0,
        )
        .unwrap();
        assert_eq!(capped["model_context_window"], 872_000);
        assert_eq!(capped["model_auto_compact_token_limit"], 784_800);
        let huge: serde_json::Value = serde_json::from_str(
            &with_config(
                None,
                &Made {
                    compact_at: Some(u64::MAX),
                    ..Default::default()
                },
            )
            .0,
        )
        .unwrap();
        assert_eq!(huge["model_context_window"], 872_000);
        assert_eq!(huge["model_auto_compact_token_limit"], 784_800);
        assert_eq!(config["model_provider"], PROVIDER);
        assert_eq!(config["model_providers"]["other"]["name"], "Other");
        let p = &config["model_providers"][PROVIDER];
        assert_eq!(p["base_url"], "https://api.openai.com/v1");
        assert_eq!(p["wire_api"], "responses");
        assert_eq!(p["supports_websockets"], false);
        assert!(p.get("env_key").is_none() && p.get("requires_openai_auth").is_none());
        assert_eq!(p["auth"]["command"], "/usr/local/bin/corra-runner");
        assert_eq!(
            p["auth"]["args"],
            json!(["agent-token", "codex", "/run/agent-token.sock"])
        );
    }

    #[test]
    fn telemetry_off_starts_codexs_app_server_with_its_telemetry_flags() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let places = Places {
            home: home.path().to_path_buf(),
            ..Places::here(false)
        };
        let bin = home.path().join("install/node_modules/.bin");
        std::fs::create_dir_all(&bin).unwrap();
        let args = home.path().join("args");
        let codex = bin.join("codex");
        std::fs::write(
            &codex,
            format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > {}\n", args.display()),
        )
        .unwrap();
        std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
        let acp = bin.join("codex-acp");
        std::fs::write(&acp, "").unwrap();

        let (script, real) = without_telemetry(&places, None, Some(acp.clone())).unwrap();
        assert_eq!(real, codex);
        let ran = std::process::Command::new(&script)
            .args(["app-server", "-c", "hooks={}"])
            .env(REAL_CODEX, &real)
            .status()
            .unwrap();
        assert!(ran.success());
        assert_eq!(
            std::fs::read_to_string(&args).unwrap(),
            "app-server\n-c\nhooks={}\n-c\nanalytics.enabled=false\n-c\nfeedback.enabled=false\n-c\notel.metrics_exporter=\"none\"\n"
        );
        let (_, chosen) = without_telemetry(&places, Some("/opt/codex".into()), Some(acp)).unwrap();
        assert_eq!(chosen, PathBuf::from("/opt/codex"));
        assert!(without_telemetry(&places, None, None).is_err());
    }
}
