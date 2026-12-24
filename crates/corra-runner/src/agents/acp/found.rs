use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use corra_proto::reply::FoundSession;
use corra_proto::runner::AgentLaunch;
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::login::Login;
use super::open::{initialize_acp, is_replay_update};
use super::turn::{NOT_THE_USER, finish_turn, start_turn};
use super::{Acp, AcpAgent, State, on_session_update};
use crate::agents::{AgentOut, Brought, SessionCtx, SignedOut, Wanted};

const MOST: usize = 500;

pub(super) fn detached(
    agent: &'static dyn AcpAgent,
    cwd: PathBuf,
    launch: AgentLaunch,
) -> (SessionCtx, mpsc::UnboundedReceiver<AgentOut>) {
    let (out, seen) = mpsc::unbounded_channel();
    let (hub, _) = mpsc::unbounded_channel();
    let (_, cmds) = mpsc::unbounded_channel();
    let ctx = SessionCtx {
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
            thread: new_id(),
            project: None,
            agent: agent.kind(),
            cwd: cwd.to_string_lossy().into_owned(),
            extra_dirs: vec![],
            resume_session: None,
            settings: AgentSettings::default(),
            next_seq: 1,
            tools: vec![],
            repos: vec![],
            agent_env: launch.env,
            account: None,
            resume_at: None,
            fork_of: None,
            context: None,
            shared: Some(SharedSession {
                telemetry: launch.telemetry,
                ..Default::default()
            }),
            rules: String::new(),
            github_sign_in: false,
            images: Default::default(),
            agent_version: None,
            handoff: None,
        },
        cwd,
        extra_dirs: vec![],
        out: crate::agents::session::Out::new(out),
        cmds,
        initial: None,
    };
    (ctx, seen)
}

pub(super) async fn opened(agent: &'static dyn AcpAgent, ctx: &SessionCtx) -> Result<Acp> {
    let bin = agent.install(ctx).await?;
    let mut acp = Acp::detached(agent, &bin, ctx).await?;
    let mut st = State::new(ctx, agent, &[]);
    initialize_acp(&mut acp, &mut st).await?;
    if let Some(method) = agent.auth_method(ctx)
        && let Err((code, msg)) = acp
            .call("authenticate", json!({ "methodId": method }))
            .await?
    {
        acp.kill().await;
        if method.contains("api-key") {
            bail!(agent.key_refused(code, &msg));
        }
        return Err(SignedOut(agent.signed_out()).into());
    }
    Ok(acp)
}

pub async fn sign_in(
    agent: &'static dyn AcpAgent,
    launch: AgentLaunch,
) -> Result<Option<(Login, String)>> {
    let (ctx, _seen) = detached(agent, crate::paths::home(), launch);
    let bin = agent.install(&ctx).await?;
    let Some(cmd) = agent.login(&bin, &ctx) else {
        return Ok(None);
    };
    Login::start(cmd, agent.program()).await.map(Some)
}

fn ms_of(at: &str) -> Option<i64> {
    let t = time::OffsetDateTime::parse(at, &time::format_description::well_known::Rfc3339).ok()?;
    i64::try_from(t.unix_timestamp_nanos() / 1_000_000).ok()
}

fn found(agent: &dyn AcpAgent, s: &Value) -> Option<FoundSession> {
    let title = s["title"].as_str().unwrap_or_default().trim();
    Some(FoundSession {
        agent: agent.kind(),
        id: s["sessionId"].as_str()?.to_string(),
        cwd: s["cwd"].as_str().unwrap_or_default().to_string(),
        title: if agent.untitled(title) {
            String::new()
        } else {
            title.to_string()
        },
        updated_at: s["updatedAt"].as_str().and_then(ms_of).unwrap_or(0),
        project: None,
    })
}

async fn list_all(acp: &mut Acp, agent: &dyn AcpAgent) -> Result<Vec<FoundSession>> {
    let name = agent.kind().name();
    let mut out = vec![];
    let mut cursor: Option<String> = None;
    loop {
        let params = match &cursor {
            Some(c) => json!({ "cursor": c }),
            None => json!({}),
        };
        let page = acp
            .call("session/list", params)
            .await?
            .map_err(|(_, m)| anyhow!("{name} couldn't list its sessions: {m}"))?;
        out.extend(
            page["sessions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| found(agent, s)),
        );
        cursor = page["nextCursor"]
            .as_str()
            .filter(|c| !c.is_empty())
            .map(String::from);
        if cursor.is_none() || out.len() >= MOST {
            return Ok(out);
        }
    }
}

pub async fn list(agent: &'static dyn AcpAgent, launch: AgentLaunch) -> Result<Vec<FoundSession>> {
    let (ctx, _seen) = detached(agent, crate::paths::home(), launch);
    let mut acp = opened(agent, &ctx).await?;
    let listed = list_all(&mut acp, agent).await;
    acp.kill().await;
    listed
}

pub async fn load(agent: &'static dyn AcpAgent, wanted: Wanted) -> Result<Brought> {
    let (ctx, _seen) = detached(agent, crate::paths::home(), wanted.launch.clone());
    let mut acp = opened(agent, &ctx).await?;
    let loaded = load_in(&mut acp, agent, wanted).await;
    acp.kill().await;
    loaded
}

pub(super) async fn load_in(
    acp: &mut Acp,
    agent: &'static dyn AcpAgent,
    wanted: Wanted,
) -> Result<Brought> {
    let name = agent.kind().name();
    let listed = list_all(acp, agent).await?;
    let s = listed
        .into_iter()
        .find(|s| s.id == wanted.session)
        .ok_or_else(|| {
            anyhow!(
                "there's no {name} session {} on this machine",
                wanted.session
            )
        })?;
    let cwd = match wanted.cwd {
        Some(c) => c,
        None if !s.cwd.is_empty() && Path::new(&s.cwd).is_dir() => s.cwd.clone(),
        None => bail!(
            "the session's folder {} isn't on this machine; pick a project",
            s.cwd
        ),
    };
    let dir = crate::paths::expand(&cwd);
    acp.early.clear();
    acp.call(
        "session/load",
        json!({ "sessionId": s.id, "cwd": dir.to_string_lossy(), "mcpServers": [] }),
    )
    .await?
    .map_err(|(_, m)| anyhow!("{name} couldn't open the session: {m}"))?;
    let (ctx, mut seen) = detached(agent, dir, wanted.launch);
    let mut st = State::new(&ctx, agent, &[]);
    st.session = s.id.clone();
    replay(&ctx, &mut st, acp.early.drain(..));
    let mut history = vec![];
    while let Ok(o) = seen.try_recv() {
        if let AgentOut::Event(e) = o {
            history.push((s.updated_at, without_usage(e)));
        }
    }
    let title = if s.title.is_empty() {
        first_prompt(&history).unwrap_or_else(|| format!("{name} session"))
    } else {
        s.title
    };
    Ok(Brought {
        cwd,
        title,
        updated_at: s.updated_at,
        history,
    })
}

fn without_usage(mut e: Event) -> Event {
    if let Event::TurnCompleted { usage, .. } = &mut e {
        *usage = None;
    }
    e
}

fn first_prompt(history: &[(i64, Event)]) -> Option<String> {
    history.iter().find_map(|(_, e)| {
        let Event::TurnStarted { input, .. } = e else {
            return None;
        };
        input.iter().find_map(|p| {
            if let InputPart::Text { text } = p {
                text.lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .map(|l| l.chars().take(80).collect())
            } else {
                None
            }
        })
    })
}

pub(super) fn replay(ctx: &SessionCtx, st: &mut State, msgs: impl IntoIterator<Item = Value>) {
    let mut said = String::new();
    for msg in msgs {
        if !is_replay_update(&msg) {
            continue;
        }
        let u = &msg["params"]["update"];
        if u["sessionUpdate"] == "user_message_chunk" {
            let ours = u["content"]["annotations"]["audience"] == json!([NOT_THE_USER]);
            if let Some(text) = u["content"]["text"].as_str().filter(|_| !ours) {
                said.push_str(text);
            }
            continue;
        }
        if !said.is_empty() {
            begin(ctx, st, std::mem::take(&mut said));
        }
        on_session_update(ctx, st, &msg["params"]);
    }
    if !said.is_empty() {
        begin(ctx, st, said);
    }
    finish_turn(ctx, st, TurnOutcome::Completed, None);
}

fn begin(ctx: &SessionCtx, st: &mut State, said: String) {
    finish_turn(ctx, st, TurnOutcome::Completed, None);
    start_turn(
        ctx,
        st,
        uuid::Uuid::now_v7().to_string(),
        vec![InputPart::Text { text: said }],
    );
}
