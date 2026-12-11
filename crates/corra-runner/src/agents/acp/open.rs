use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::settings::apply_settings;
use super::turn::{drop_held, finish_turn, hold, start_wake};
use super::{Acp, Inject, State, absorb_choice_updates, announce};
use crate::agents::{SessionCmd, SessionCtx};

pub(super) async fn initialize_acp(acp: &mut Acp, st: &mut State) -> Result<()> {
    let mut caps = json!({ "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false, "subagents": {} });
    if let Some(meta) = st.agent.client_meta() {
        caps["_meta"] = meta;
    }
    let init = acp
        .call(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": caps,
                "clientInfo": { "name": "corra", "version": env!("CARGO_PKG_VERSION") },
            }),
        )
        .await?
        .map_err(|(_, m)| anyhow!("{} didn't start: {m}", acp.program))?;
    tracing::info!(
        "{} {}",
        acp.program,
        init["agentInfo"]["version"].as_str().unwrap_or("?")
    );
    st.harness = HarnessInfo::of(st.agent.kind()).with_acp_capabilities(&init);
    st.inject = inject_of(&init);
    st.quota = super::quota::offered(&init);
    Ok(())
}

pub(super) fn inject_of(init: &Value) -> Inject {
    let caps = &init["agentCapabilities"];
    if caps["_meta"]["antigravity"]["systemPrompt"]["append"] == true {
        Inject::AgyMeta
    } else if caps["sessionCapabilities"]
        .get("systemPrompt")
        .is_some_and(|v| !v.is_null())
    {
        Inject::SystemPrompt
    } else {
        Inject::None
    }
}

pub(super) fn with_context(ctx: &SessionCtx, st: &State, mut params: Value) -> Value {
    let text = crate::agents::runtime_context(ctx);
    match st.inject {
        Inject::AgyMeta => {
            params["_meta"] = json!({ "antigravity": { "systemPrompt": { "append": text } } })
        }
        Inject::SystemPrompt => {
            params["systemPrompt"] =
                json!({ "mode": "append", "content": [{ "type": "text", "text": text }] })
        }
        Inject::None => {}
    }
    params
}

pub(super) fn is_replay_update(msg: &Value) -> bool {
    if msg["method"].as_str() != Some("session/update") {
        return false;
    }
    !matches!(
        msg["params"]["update"]["sessionUpdate"].as_str(),
        Some(
            "available_commands_update"
                | "current_mode_update"
                | "config_option_update"
                | "config_options_update"
        )
    )
}

pub(super) fn session_params(
    ctx: &SessionCtx,
    st: &State,
    servers: &[Value],
    id: Option<&str>,
) -> Value {
    let dirs: Vec<String> = ctx
        .extra_dirs
        .iter()
        .map(|d| d.to_string_lossy().to_string())
        .collect();
    let mut params = json!({
        "cwd": ctx.cwd.to_string_lossy(),
        "mcpServers": servers,
        "additionalDirectories": dirs,
    });
    if let Some(id) = id {
        params["sessionId"] = json!(id);
    }
    with_context(ctx, st, params)
}

pub(super) async fn reopen_session(
    acp: &mut Acp,
    params: Value,
) -> Result<Result<Value, (i64, String)>> {
    match acp.call("session/resume", params.clone()).await? {
        Ok(r) => return Ok(Ok(r)),
        Err((code, msg)) if code == -32002 => return Ok(Err((code, msg))),
        Err(_) => {}
    }
    if acp.can_respawn {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    match acp.call("session/resume", params.clone()).await? {
        Ok(r) => return Ok(Ok(r)),
        Err((code, msg)) if code == -32002 => return Ok(Err((code, msg))),
        Err(_) => {}
    }
    acp.call_filtered("session/load", params, is_replay_update)
        .await
}

pub(super) async fn respawn_without_bypass(
    ctx: &mut SessionCtx,
    acp: &mut Acp,
    bin: &Path,
    servers: &[Value],
    st: &mut State,
) -> Result<()> {
    st.needs_respawn = false;
    if !acp.can_respawn || !acp.bypass_flag || st.bypass || st.session.is_empty() {
        return Ok(());
    }
    acp.kill().await;
    st.pending.clear();
    *acp = Acp::spawn(st.agent, bin, ctx, false)?;
    initialize_acp(acp, st).await?;
    authenticate(ctx, acp, bin, st).await?;
    let params = session_params(ctx, st, servers, Some(&st.session));
    match reopen_session(acp, params).await? {
        Ok(r) => {
            st.choices.read(&r);
            absorb_choice_updates(acp, st);
        }
        Err((_, m)) => {
            bail!(
                "{} couldn't reopen the session after leaving bypass mode: {m}",
                st.agent.kind().name()
            )
        }
    }
    apply_settings(ctx, acp, st, st.settings.clone(), true).await?;
    announce(ctx, st);
    Ok(())
}

pub(super) async fn authenticate(
    ctx: &mut SessionCtx,
    acp: &mut Acp,
    bin: &Path,
    st: &mut State,
) -> Result<()> {
    let Some(method) = st.agent.auth_method(ctx) else {
        return Ok(());
    };
    loop {
        match acp
            .call("authenticate", json!({ "methodId": method }))
            .await?
        {
            Ok(_) => return Ok(()),
            Err((code, msg)) if method.contains("api-key") => {
                bail!(st.agent.key_refused(code, &msg))
            }
            Err(_) => {
                if !sign_in(ctx, bin, st).await? {
                    bail!(st.agent.signed_out());
                }
            }
        }
    }
}

pub(super) async fn sign_in(ctx: &mut SessionCtx, bin: &Path, st: &mut State) -> Result<bool> {
    let Some((mut login, url)) = Login::start(st, bin, ctx).await? else {
        return Ok(false);
    };
    let label = st.agent.kind().name();
    let turn = match st.turns.open().cloned() {
        Some(t) => t,
        None => start_wake(ctx, st, Some(format!("{label} needs you to sign in."))),
    };
    let request = format!("signin-{}", uuid::Uuid::now_v7());
    ctx.out.event(Event::Request {
        id: request.clone(),
        turn,
        request: AgentRequest::HubAction {
            action: "agent.sign_in".into(),
            input: json!({ "agent": label, "url": url }),
        },
    });
    ctx.out.status(ThreadStatus::Waiting);
    loop {
        let Some(cmd) = ctx.cmds.recv().await else {
            return Ok(false);
        };
        match cmd {
            SessionCmd::SignIn { request: r, code } if r == request => {
                let failure = login.finish(&code).await?;
                ctx.out.status(ThreadStatus::Running);
                return match failure {
                    None => {
                        ctx.out.notice(
                            NoticeLevel::Info,
                            format!("Signed in to {label} on this machine."),
                        );
                        Ok(true)
                    }
                    Some(why) => {
                        ctx.out.notice(
                            NoticeLevel::Warning,
                            format!("That sign-in didn't work{why}. Try again with a new link."),
                        );
                        Box::pin(sign_in(ctx, bin, st)).await
                    }
                };
            }
            SessionCmd::Respond {
                request: r,
                response,
            } if r == request && !matches!(response, RequestResponse::Allow { .. }) => {
                login.stop().await;
                give_up_sign_in(ctx, st, request, response);
                return Ok(false);
            }
            SessionCmd::Interrupt | SessionCmd::Stop => {
                login.stop().await;
                give_up_sign_in(ctx, st, request, RequestResponse::Cancelled);
                return Ok(false);
            }
            SessionCmd::Send { input, .. } => hold(ctx, st, input),
            SessionCmd::Settings(s) => st.settings.merge(&s),
            SessionCmd::SignIn { .. }
            | SessionCmd::Respond { .. }
            | SessionCmd::StopTask { .. } => {}
        }
    }
}

fn give_up_sign_in(ctx: &SessionCtx, st: &mut State, request: String, response: RequestResponse) {
    ctx.out.event(Event::RequestResolved {
        id: request,
        response,
    });
    drop_held(ctx, st);
    finish_turn(ctx, st, TurnOutcome::Interrupted, None);
}

struct Login {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
}

impl Login {
    async fn start(st: &State, bin: &Path, ctx: &SessionCtx) -> Result<Option<(Login, String)>> {
        let Some(mut cmd) = st.agent.login(bin, ctx) else {
            return Ok(None);
        };
        let program = st.agent.program();
        let mut child = cmd
            .spawn()
            .with_context(|| format!("starting {program} acp --login"))?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?;
        let mut out =
            BufReader::new(child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?).lines();
        let url = tokio::time::timeout(Duration::from_secs(60), async {
            while let Ok(Some(l)) = out.next_line().await {
                if let Some(u) = l.split_whitespace().find(|w| w.starts_with("https://")) {
                    return Some(u.to_string());
                }
            }
            None
        })
        .await
        .ok()
        .flatten()
        .ok_or_else(|| anyhow!("{program} didn't print a sign-in link"))?;
        Ok(Some((Login { child, stdin }, url)))
    }

    async fn finish(&mut self, code: &str) -> Result<Option<String>> {
        self.stdin
            .write_all(format!("{}\n", code.trim()).as_bytes())
            .await?;
        self.stdin.flush().await?;
        let status = tokio::time::timeout(Duration::from_secs(90), self.child.wait()).await;
        let mut err = String::new();
        if let Some(mut e) = self.child.stderr.take()
            && let Ok(Err(e)) =
                tokio::time::timeout(Duration::from_secs(2), e.read_to_string(&mut err)).await
        {
            tracing::debug!("couldn't read the sign-in's errors: {e}");
        }
        if matches!(status, Ok(Ok(s)) if s.success()) {
            return Ok(None);
        }
        self.stop().await;
        Ok(Some(
            err.lines()
                .last()
                .map(|l| l.trim().trim_end_matches('.'))
                .filter(|l| !l.is_empty())
                .map(|l| format!(": {l}"))
                .unwrap_or_default(),
        ))
    }

    async fn stop(&mut self) {
        if let Err(e) = self.child.kill().await {
            tracing::debug!("couldn't stop the sign-in: {e}");
        }
    }
}

pub(super) async fn open_session(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    servers: &[Value],
) -> Result<()> {
    let label = st.agent.kind().name();
    if let Some(id) = &ctx.spec.resume_session {
        let params = session_params(ctx, st, servers, Some(id));
        match reopen_session(acp, params).await? {
            Ok(r) => {
                st.session = id.clone();
                st.choices.read(&r);
                absorb_choice_updates(acp, st);
                return Ok(());
            }
            Err((_, m)) => ctx.out.event(Event::Notice {
                level: NoticeLevel::Warning,
                text: format!(
                    "{label} couldn't reopen this conversation ({m}), so it starts a new one."
                ),
            }),
        }
    } else if let Some(fork) = &ctx.spec.fork_of {
        let params = session_params(ctx, st, servers, Some(&fork.session));
        match acp.call("session/fork", params).await? {
            Ok(r) if r["sessionId"].as_str().is_some_and(|s| !s.is_empty()) => {
                st.session = r["sessionId"].as_str().unwrap_or_default().to_string();
                st.choices.read(&r);
                absorb_choice_updates(acp, st);
                return Ok(());
            }
            Ok(_) | Err(_) => ctx.out.event(Event::Notice {
                level: NoticeLevel::Warning,
                text: format!(
                    "{label} couldn't fork that conversation, so this thread starts a new one."
                ),
            }),
        }
    }
    let params = session_params(ctx, st, servers, None);
    let r = match acp.call("session/new", params).await? {
        Ok(r) => r,
        Err((_, m)) if m.to_ascii_lowercase().contains("auth") => {
            bail!("{} ({m})", st.agent.signed_out())
        }
        Err((_, m)) => bail!("{label} didn't open a conversation: {m}"),
    };
    st.session = r["sessionId"].as_str().unwrap_or_default().to_string();
    if st.session.is_empty() {
        bail!("{label} opened a conversation without an id");
    }
    st.session_cost = Some(0.0);
    st.choices.read(&r);
    absorb_choice_updates(acp, st);
    Ok(())
}
