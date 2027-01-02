use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail};
use corra_proto::*;
use serde_json::{Value, json};

use super::login::Login;
use super::settings::apply_settings;
use super::turn::{drop_held, finish_turn, hold, start_turn, start_wake};
use super::{Acp, Inject, State, absorb_choice_updates, announce};
use crate::agents::child::GaveUp;
use crate::agents::{Message, SessionCmd, SessionCtx, SessionLost};

pub(super) async fn initialize_acp(acp: &mut Acp, st: &mut State) -> Result<()> {
    let mut caps = json!({ "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false, "subagents": {}, "elicitation": { "form": {} } });
    if st.harness.compaction.in_timeline {
        caps["session"] = json!({ "compaction": {} });
    }
    if let Some(meta) = st.agent.client_meta() {
        caps["_meta"] = meta;
    }
    let init = acp
        .initialize(json!({
            "protocolVersion": 1,
            "clientCapabilities": caps,
            "clientInfo": { "name": "corra", "version": env!("CARGO_PKG_VERSION") },
        }))
        .await?;
    tracing::info!(
        "{} {}",
        acp.program,
        init["agentInfo"]["version"].as_str().unwrap_or("?")
    );
    let harness = st.agent.harness().with_acp_capabilities(&init);
    st.harness = st.agent.can(&init, harness);
    st.inject = inject_of(&init);
    st.quota = super::quota::offered(&init);
    st.steering = init["_meta"]["steering"]["supported"] == true;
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
    *acp = Acp::spawn_child(st.agent, bin, ctx, false)?;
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
    let Some(cmd) = st.agent.login(bin, ctx) else {
        return Ok(false);
    };
    let (mut login, asks) = Login::start(cmd, st.agent.program()).await?;
    let label = st.agent.kind().name();
    let turn = match st.turns.open().cloned() {
        Some(t) => t,
        None => match st.reserved.take() {
            Some((turn, input)) => {
                start_turn(ctx, st, turn.clone(), input);
                turn
            }
            None => start_wake(ctx, st, Some(format!("{label} needs you to sign in."))),
        },
    };
    let request = format!("signin-{}", uuid::Uuid::now_v7());
    ctx.out.event(Event::Request {
        id: request.clone(),
        turn,
        request: AgentRequest::HubAction {
            action: "agent.sign_in".into(),
            input: json!({ "agent": label, "url": asks.url }),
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
                return Err(GaveUp.into());
            }
            SessionCmd::Interrupt | SessionCmd::Stop => {
                login.stop().await;
                give_up_sign_in(ctx, st, request, RequestResponse::Cancelled);
                return Err(GaveUp.into());
            }
            SessionCmd::Send {
                id,
                input,
                settings,
            } => {
                if let Some(s) = settings {
                    st.settings.merge(&s);
                }
                hold(
                    ctx,
                    st,
                    Message {
                        id,
                        input,
                        note: None,
                    },
                );
            }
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

pub(super) async fn open_session(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    servers: &[Value],
) -> Result<()> {
    let label = st.agent.kind().name();
    let rewound = ctx
        .spec
        .resume_session
        .as_ref()
        .zip(ctx.spec.resume_at.as_ref());
    let forked = ctx.spec.fork_of.as_ref();
    let copied = rewound
        .map(|(session, at)| (session, Some(at), "rewind"))
        .or_else(|| forked.map(|f| (&f.session, f.at_message.as_ref(), "fork")));
    if let Some((session, at, doing)) = copied {
        let mut params = session_params(ctx, st, servers, Some(session));
        if let Some(at) = at {
            st.agent.fork_at(&mut params, at);
        }
        let lost = |why: String| {
            SessionLost(format!(
                "{label} couldn't {doing} that conversation{why}. Your saved conversation was kept, so its history isn't lost. Try sending your message again."
            ))
        };
        let r = match acp.call("session/fork", params).await? {
            Ok(r) => r,
            Err((_, m)) => return Err(lost(format!(" ({m})")).into()),
        };
        let Some(id) = r["sessionId"].as_str().filter(|s| !s.is_empty()) else {
            return Err(lost(": the agent returned it without a session id".into()).into());
        };
        st.session = id.to_string();
        st.choices.read(&r);
        absorb_choice_updates(acp, st);
        return Ok(());
    }
    if let Some(id) = &ctx.spec.resume_session {
        let params = session_params(ctx, st, servers, Some(id));
        match reopen_session(acp, params).await? {
            Ok(r) => {
                st.session = id.clone();
                st.choices.read(&r);
                absorb_choice_updates(acp, st);
                return Ok(());
            }
            Err((_, m)) => return Err(SessionLost(format!("{label} couldn't reopen this conversation ({m}). Your saved conversation was kept, so its history isn't lost. Try sending your message again.")).into()),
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
