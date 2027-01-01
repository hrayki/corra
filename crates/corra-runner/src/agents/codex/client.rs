use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use corra_proto::runner::AgentLaunch;
use serde_json::{Value, json};
use tokio::process::Command;

use super::auth::Auth;
use super::install::installed;
use crate::agents::SignedOut;
use crate::agents::child::JsonlChild;

const ENDS_IN: std::time::Duration = std::time::Duration::from_secs(5);

pub struct Rpc {
    io: JsonlChild,
    next: u64,
    pub early: VecDeque<Value>,
    pub auth: Auth,
}

pub fn command(
    bin: &Path,
    cwd: &Path,
    env: &[(String, String)],
    auth: &Auth,
    telemetry_off: bool,
) -> Command {
    let mut cmd = Command::new(bin);
    cmd.arg("app-server");
    if !matches!(auth, Auth::Local) {
        cmd.args(["-c", "cli_auth_credentials_store=\"ephemeral\""]);
    }
    if telemetry_off {
        cmd.args([
            "-c",
            "analytics.enabled=false",
            "-c",
            "feedback.enabled=false",
            "-c",
            "otel.metrics_exporter=\"none\"",
        ]);
    }
    cmd.current_dir(cwd)
        .env_remove("CORRA_TOKEN")
        .env_remove("CORRA_TOKEN_FILE");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd
}

impl Rpc {
    pub fn spawn(
        cmd: Command,
        auth: Auth,
        rec: Option<crate::agents::record::Recorder>,
    ) -> Result<Rpc> {
        let io = JsonlChild::spawn(cmd, "codex app-server", "codex", rec)?;
        Ok(Rpc {
            io,
            next: 0,
            early: VecDeque::new(),
            auth,
        })
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        self.next += 1;
        let id = self.next;
        self.io
            .write_json(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;
        Ok(id)
    }

    pub async fn notify(&mut self, method: &str) -> Result<()> {
        self.io
            .write_json(&json!({ "jsonrpc": "2.0", "method": method }))
            .await
    }

    pub async fn reply(&mut self, id: &Value, result: Value) -> Result<()> {
        self.io
            .write_json(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))
            .await
    }

    pub async fn reply_error(&mut self, id: &Value, code: i64, message: &str) -> Result<()> {
        self.io
            .write_json(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": code, "message": message },
            }))
            .await
    }

    async fn read_raw(&mut self) -> Result<Option<Value>> {
        self.io.next_json().await
    }

    pub async fn read(&mut self) -> Result<Option<Value>> {
        if let Some(msg) = self.early.pop_front() {
            return Ok(Some(msg));
        }
        self.io.next_json().await
    }

    pub async fn call(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Result<Value, (i64, String)>> {
        let id = self.request(method, params).await?;
        loop {
            let Some(msg) = self.read_raw().await? else {
                bail!("codex app-server closed before answering {method}");
            };
            if msg["id"].as_u64() == Some(id) && msg.get("method").is_none() {
                if let Some(e) = msg.get("error") {
                    return Ok(Err((
                        e["code"].as_i64().unwrap_or(0),
                        e["message"].as_str().unwrap_or("").to_string(),
                    )));
                }
                return Ok(Ok(msg["result"].clone()));
            }
            if msg["method"] == "account/chatgptAuthTokens/refresh" {
                self.answer_refresh(&msg).await?;
                continue;
            }
            self.early.push_back(msg);
        }
    }

    async fn answer_refresh(&mut self, msg: &Value) -> Result<()> {
        let id = msg["id"].clone();
        match self.auth.refresh().await {
            Ok(creds) => self.reply(&id, super::auth::refresh_result(&creds)).await,
            Err(e) => self.reply_error(&id, -32000, &e).await,
        }
    }

    pub async fn kill(&mut self) {
        self.io.kill().await;
    }

    pub async fn tail(&mut self) -> String {
        self.io.stderr_tail().await
    }

    pub async fn how_it_ended(&mut self) -> String {
        let status = match tokio::time::timeout(ENDS_IN, self.io.wait()).await {
            Ok(Ok(status)) => status.to_string(),
            _ => "its connection closed".into(),
        };
        format!("It ended with {status}.\n{}", self.tail().await)
    }

    pub async fn wait_code(&mut self) -> Option<i32> {
        self.io.wait().await.ok().and_then(|s| s.code())
    }
}

pub async fn initialize(rpc: &mut Rpc) -> Result<()> {
    let init = rpc
        .call(
            "initialize",
            json!({
                "clientInfo": {
                    "name": "corra",
                    "title": "Corra",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "capabilities": { "experimentalApi": true, "requestAttestation": false },
            }),
        )
        .await?
        .map_err(|(_, m)| anyhow!("codex app-server didn't start: {m}"))?;
    tracing::info!(
        "codex app-server {}",
        init["userAgent"].as_str().unwrap_or("?")
    );
    rpc.notify("initialized").await
}

pub async fn authenticate(rpc: &mut Rpc) -> Result<()> {
    if matches!(rpc.auth, Auth::Local) {
        let account = rpc
            .call("account/read", json!({ "refreshToken": false }))
            .await?
            .map_err(|(_, m)| anyhow!("{m}"))?;
        if account["account"].is_null() && account["requiresOpenaiAuth"] != false {
            return Err(SignedOut(super::SIGN_IN.into()).into());
        }
        return Ok(());
    }
    let auth = rpc.auth.clone();
    let params = auth.login_params().await?;
    match rpc.call("account/login/start", params).await? {
        Ok(_) => Ok(()),
        Err((_, m)) => bail!("{}", auth.login_refused(&m)),
    }
}

pub async fn start(
    launch: &AgentLaunch,
    tokens: Option<crate::agent_token::Client>,
    cwd: &Path,
) -> Result<Rpc> {
    let env = &launch.env;
    let bin = installed().ok_or_else(|| anyhow!("Codex isn't on this machine"))?;
    let auth = super::auth::auth_for(env, tokens)?;
    let cmd = command(
        &bin,
        cwd,
        env,
        &auth,
        super::telemetry_off(env, launch.telemetry),
    );
    let mut rpc = Rpc::spawn(cmd, auth, None)?;
    if let Err(e) = initialize(&mut rpc).await {
        rpc.kill().await;
        return Err(e);
    }
    Ok(rpc)
}

pub async fn open(
    launch: &AgentLaunch,
    tokens: Option<crate::agent_token::Client>,
    cwd: &Path,
) -> Result<Rpc> {
    let mut rpc = start(launch, tokens, cwd).await?;
    if let Err(e) = authenticate(&mut rpc).await {
        rpc.kill().await;
        return Err(e);
    }
    Ok(rpc)
}

pub fn bin_or_err() -> Result<PathBuf> {
    installed().ok_or_else(|| anyhow!("Codex isn't on this machine"))
}
