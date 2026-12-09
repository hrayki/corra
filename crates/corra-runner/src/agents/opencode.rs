use std::path::{Path, PathBuf};

use anyhow::Result;
use corra_proto::{AgentKind, Event, NoticeLevel, Subagent};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::process::Command;

use super::SessionCtx;
use super::acp::{AcpAgent, ChildNotice, ChildUpdate};
use super::harness::Harness;

pub struct Opencode;

impl Harness for Opencode {
    fn kind(&self) -> AgentKind {
        AgentKind::Opencode
    }

    fn installed(&self) -> Option<PathBuf> {
        installed()
    }

    fn session_base(&self, _cwd: &Path) -> PathBuf {
        store_dir()
    }

    fn session_files(&self, _cwd: &Path, _session: &str) -> Vec<PathBuf> {
        vec![]
    }

    fn run(&'static self, ctx: SessionCtx) -> BoxFuture<'static, ()> {
        Box::pin(super::acp::run(ctx, self))
    }
}

impl AcpAgent for Opencode {
    fn program(&self) -> &'static str {
        "opencode"
    }

    fn install<'a>(&'a self, ctx: &'a SessionCtx) -> BoxFuture<'a, Result<PathBuf>> {
        Box::pin(install(ctx))
    }

    fn args(&self, cmd: &mut Command, _ctx: &SessionCtx, _bypass: bool) {
        cmd.arg("acp").env("OPENCODE_DISABLE_AUTOUPDATE", "1");
    }

    fn env(&self, cmd: &mut Command, ctx: &SessionCtx) {
        context(cmd, ctx);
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

    fn child_update(&self, method: &str, params: &Value) -> Option<ChildNotice> {
        (method == CHILD_UPDATE)
            .then(|| child_update(params))
            .flatten()
    }

    fn client_meta(&self) -> Option<Value> {
        Some(json!({ "opencode/child-session-updates": true }))
    }
}

const SIGN_IN: &str = "OpenCode needs a provider sign-in on this machine: add a provider's API key in Settings › Keys, or run `opencode auth login` there.";

const REFUSED: &str = "OpenCode couldn't sign in to this model's provider: add or check its key in Settings › Keys, run `opencode auth login` on this machine, or pick a free model.";

const CHILD: &str = "opencode/child-session";

const CHILD_UPDATE: &str = "opencode/session/child_update";

const CONFIG: &str = "OPENCODE_CONFIG_CONTENT";

pub fn installed() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CORRA_OPENCODE_BIN") {
        return Some(PathBuf::from(p));
    }
    let own = super::updates::Places::here(false).opencode_bin();
    if own.is_file() {
        return Some(own);
    }
    super::on_path("opencode")
}

async fn install(ctx: &SessionCtx) -> Result<PathBuf> {
    if let Some(p) = installed() {
        return Ok(p);
    }
    let places = super::updates::Places::here(false);
    let client = super::updates::client();
    let release = super::updates::opencode_latest(&client, &places).await?;
    let _ = ctx.out.send(super::AgentOut::Event(Event::Notice {
        level: NoticeLevel::Info,
        text: format!("Installing OpenCode {} on this machine.", release.version),
    }));
    super::updates::install_missing_opencode(&client, &places, &release).await
}

fn with_instructions(existing: Option<&str>, file: &str) -> Option<String> {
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
    Some(config.to_string())
}

fn context(cmd: &mut Command, ctx: &SessionCtx) {
    let path = super::updates::Places::here(false).opencode_context(&ctx.spec.thread.to_string());
    let written = path
        .parent()
        .map(std::fs::create_dir_all)
        .unwrap_or(Ok(()))
        .and_then(|_| std::fs::write(&path, super::runtime_context(ctx)));
    if let Err(e) = written {
        tracing::warn!("couldn't write OpenCode's corra context: {e}");
        return;
    }
    let existing = ctx
        .spec
        .agent_env
        .iter()
        .rev()
        .find(|(k, _)| k == CONFIG)
        .map(|(_, v)| v.clone())
        .or_else(|| std::env::var(CONFIG).ok());
    match with_instructions(existing.as_deref(), &path.to_string_lossy()) {
        Some(config) => {
            cmd.env(CONFIG, config);
        }
        None => {
            tracing::warn!("{CONFIG} isn't a JSON object, so OpenCode runs without corra's context")
        }
    }
}

fn store_dir() -> PathBuf {
    crate::files::home().join(".local/share/opencode")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corra_s_context_joins_any_opencode_config_the_project_already_sets() {
        let file = "/home/me/.corra/opencode/context/t1.md";
        assert_eq!(
            with_instructions(None, file).as_deref(),
            Some(r#"{"instructions":["/home/me/.corra/opencode/context/t1.md"]}"#)
        );
        let theirs =
            r#"{"model":"anthropic/claude-sonnet-5-5","instructions":["AGENTS.local.md"]}"#;
        let merged: Value =
            serde_json::from_str(&with_instructions(Some(theirs), file).unwrap()).unwrap();
        assert_eq!(merged["model"], "anthropic/claude-sonnet-5-5");
        assert_eq!(merged["instructions"], json!(["AGENTS.local.md", file]));
        assert_eq!(with_instructions(Some("not json"), file), None);
        assert_eq!(
            with_instructions(Some(r#"{"instructions":"x"}"#), file),
            None
        );
    }

    #[test]
    fn a_child_update_from_opencode_names_the_child_and_what_happened() {
        let p = |status: &str| json!({"rootSessionId":"ses_root","childSessionId":"ses_kid","parentSessionId":"ses_root","depth":1,"title":"Run sleep 20 then cat a.txt","type":"status","status":status});
        assert_eq!(
            Opencode.child_update(CHILD_UPDATE, &p("created")),
            Some(ChildNotice {
                child: "ses_kid".into(),
                title: Some("Run sleep 20 then cat a.txt".into()),
                what: ChildUpdate::Running
            })
        );
        assert_eq!(
            child_update(&p("completed")).unwrap().what,
            ChildUpdate::Ended { failed: false }
        );
        for s in ["failed", "interrupted"] {
            assert_eq!(
                child_update(&p(s)).unwrap().what,
                ChildUpdate::Ended { failed: true }
            );
        }
        assert_eq!(Opencode.child_update("session/update", &p("created")), None);
        let up = json!({"childSessionId":"ses_kid","type":"update","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello"}}});
        assert!(
            matches!(child_update(&up), Some(ChildNotice { title: None, what: ChildUpdate::Update(u), .. }) if u["content"]["text"] == "hello")
        );
        let done = json!({"sessionUpdate":"tool_call_update","toolCallId":"call_1","status":"completed","rawOutput":{"metadata":{"sessionID":"ses_kid","status":"running","truncated":false}}});
        assert_eq!(backgrounded(&done).as_deref(), Some("ses_kid"));
        let shell = json!({"rawOutput":{"metadata":{"status":"completed","exit":0}}});
        assert_eq!(backgrounded(&shell), None);
    }
}
