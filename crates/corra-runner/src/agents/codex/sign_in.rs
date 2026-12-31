use std::time::Duration;

use anyhow::{Result, bail};
use corra_proto::runner::AgentLaunch;
use corra_proto::*;
use serde_json::{Value, json};

use super::super::acp::login::{Asks, Login};
use super::super::child::GaveUp;
use super::super::{Message, SessionCmd, SessionCtx};
use super::client::{self, Rpc};
use super::session::{Driver, finish_turn, give_back_all, start_turn};
use super::stream::State;

const LASTS: Duration = Duration::from_secs(15 * 60);
const TRIES: u32 = 3;

struct Device {
    id: String,
    asks: Asks,
}

enum Ended {
    SignedIn,
    Failed(String),
    Given(RequestResponse),
}

async fn device(rpc: &mut Rpc) -> Result<Device> {
    let started = rpc
        .call(
            "account/login/start",
            json!({ "type": "chatgptDeviceCode" }),
        )
        .await?;
    let started = match started {
        Ok(r) => r,
        Err((_, m)) => bail!("Codex couldn't start a sign-in: {m}"),
    };
    let text = |k: &str| started[k].as_str().map(String::from);
    let (Some(id), Some(url), Some(code)) =
        (text("loginId"), text("verificationUrl"), text("userCode"))
    else {
        bail!("Codex didn't give a sign-in link");
    };
    Ok(Device {
        id,
        asks: Asks {
            url,
            code: Some(code),
            expires_at: Some(now_ms() + LASTS.as_millis() as i64),
        },
    })
}

fn outcome(msg: &Value, id: &str) -> Option<Option<String>> {
    let about = &msg["params"];
    if msg["method"] != "account/login/completed" || about["loginId"].as_str() != Some(id) {
        return None;
    }
    Some((about["success"] != true).then(|| {
        let why = about["error"].as_str().unwrap_or_default();
        let why = why.trim().trim_end_matches('.');
        if why.is_empty() {
            String::new()
        } else {
            format!(": {why}")
        }
    }))
}

pub async fn on_this_machine(launch: AgentLaunch) -> Result<(Login, Asks)> {
    let mut rpc = client::start(&launch, None, &crate::paths::home()).await?;
    let Device { id, asks } = device(&mut rpc).await?;
    let done = Box::pin(async move {
        loop {
            let Some(msg) = rpc.read().await? else {
                return Ok(Some(": Codex stopped".to_string()));
            };
            if let Some(ended) = outcome(&msg, &id) {
                rpc.kill().await;
                return Ok(ended);
            }
        }
    });
    Ok((Login::Device(done), asks))
}

pub async fn in_the_thread(
    ctx: &mut SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
) -> Result<()> {
    let label = AgentKind::Codex.name();
    let Some(msg) = driver.reserved.clone() else {
        bail!(super::SIGN_IN);
    };
    start_turn(ctx, st, msg.id.clone(), msg.input.clone());
    for tries_left in (0..TRIES).rev() {
        let device = device(rpc).await?;
        let request = format!("signin-{}", uuid::Uuid::now_v7());
        ctx.out.event(Event::Request {
            id: request.clone(),
            turn: msg.id.clone(),
            request: AgentRequest::HubAction {
                action: "agent.sign_in".into(),
                input: json!({
                    "agent": label,
                    "url": device.asks.url,
                    "code": device.asks.code,
                    "expires_at": device.asks.expires_at,
                }),
            },
        });
        ctx.out.status(ThreadStatus::Waiting);
        let ended = tokio::time::timeout(LASTS, waited(ctx, rpc, st, driver, &device, &request));
        let ended = match ended.await {
            Ok(ended) => ended?,
            Err(_) => {
                ctx.out.notice(
                    NoticeLevel::Warning,
                    format!("Nobody signed in to {label} in time. Send your message again for a new code."),
                );
                Ended::Given(RequestResponse::CANCELLED)
            }
        };
        let response = match &ended {
            Ended::SignedIn => RequestResponse::Allow { always: false },
            Ended::Failed(_) => RequestResponse::CANCELLED,
            Ended::Given(response) => response.clone(),
        };
        ctx.out.event(Event::RequestResolved {
            id: request,
            response,
        });
        match ended {
            Ended::SignedIn => {
                ctx.out.notice(
                    NoticeLevel::Info,
                    format!("Signed in to {label} on this computer."),
                );
                ctx.out.status(ThreadStatus::Running);
                return Ok(());
            }
            Ended::Failed(why) => {
                let next = if tries_left > 0 {
                    "Try again with the new code."
                } else {
                    "Send your message again to try once more."
                };
                ctx.out.notice(
                    NoticeLevel::Warning,
                    format!("That sign-in didn't work{why}. {next}"),
                );
            }
            Ended::Given(_) => {
                let cancel = json!({ "loginId": device.id });
                rpc.request("account/login/cancel", cancel).await?;
                break;
            }
        }
    }
    driver.reserved = None;
    give_back_all(ctx, st, driver);
    finish_turn(ctx, st, TurnOutcome::Interrupted, None);
    ctx.out.status(ThreadStatus::Idle);
    Err(GaveUp.into())
}

async fn waited(
    ctx: &mut SessionCtx,
    rpc: &mut Rpc,
    st: &mut State,
    driver: &mut Driver,
    device: &Device,
    request: &str,
) -> Result<Ended> {
    loop {
        let cmd = tokio::select! {
            msg = rpc.read() => {
                let Some(msg) = msg? else { bail!("Codex stopped") };
                match outcome(&msg, &device.id) {
                    Some(None) => return Ok(Ended::SignedIn),
                    Some(Some(why)) => return Ok(Ended::Failed(why)),
                    None => continue,
                }
            }
            cmd = ctx.cmds.recv() => cmd,
        };
        match cmd {
            None | Some(SessionCmd::Interrupt | SessionCmd::Stop) => {
                return Ok(Ended::Given(RequestResponse::CANCELLED));
            }
            Some(SessionCmd::Respond {
                request: r,
                response,
            }) if r == request && !matches!(response, RequestResponse::Allow { .. }) => {
                return Ok(Ended::Given(response));
            }
            Some(SessionCmd::Send {
                id,
                input,
                settings,
            }) => {
                if let Some(s) = settings {
                    st.settings.merge(&s);
                }
                let msg = driver.msg(Message {
                    id,
                    input,
                    note: None,
                });
                driver.hold(msg);
            }
            Some(SessionCmd::Settings(s)) => st.settings.merge(&s),
            Some(
                SessionCmd::Respond { .. }
                | SessionCmd::SignIn { .. }
                | SessionCmd::StopTask { .. },
            ) => {}
        }
    }
}
