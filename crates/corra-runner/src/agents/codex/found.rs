use anyhow::{Result, anyhow};
use corra_proto::InputPart;
use corra_proto::reply::FoundSession;
use corra_proto::runner::AgentLaunch;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::super::session::Out;
use super::super::{AgentOut, Loaded, SessionCtx, Wanted};
use super::client;
use super::stream::{self, State};
use crate::agents::session::Turns;

const PAGE: usize = 200;
const TURNS: usize = 20;

fn ms_of(n: f64) -> i64 {
    if n <= 0.0 {
        0
    } else if n > 1_000_000_000_000.0 {
        n as i64
    } else {
        (n * 1000.0) as i64
    }
}

fn found(s: &Value) -> Option<FoundSession> {
    let id = s["id"].as_str()?;
    let name = s["name"].as_str().unwrap_or_default().trim();
    let preview = s["preview"].as_str().unwrap_or_default();
    let title = if !name.is_empty() {
        name.to_string()
    } else {
        preview
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(|l| l.chars().take(80).collect())
            .unwrap_or_default()
    };
    Some(FoundSession {
        agent: corra_proto::AgentKind::Codex,
        id: id.to_string(),
        cwd: s["cwd"].as_str().unwrap_or_default().to_string(),
        title,
        updated_at: s["updatedAt"].as_f64().map(ms_of).unwrap_or(0),
        repo: s["gitInfo"]["originUrl"]
            .as_str()
            .and_then(crate::git::repo_of_url),
    })
}

pub async fn list(
    launch: AgentLaunch,
    tokens: Option<crate::agent_token::Client>,
) -> Result<Vec<FoundSession>> {
    let mut rpc = client::open(&launch, tokens, &crate::paths::home()).await?;
    let listed = list_in(&mut rpc).await;
    rpc.kill().await;
    listed
}

async fn list_in(rpc: &mut client::Rpc) -> Result<Vec<FoundSession>> {
    let mut out = vec![];
    let mut cursor: Option<String> = None;
    loop {
        let mut params = json!({ "limit": PAGE });
        if let Some(c) = &cursor {
            params["cursor"] = json!(c);
        }
        let page = rpc
            .call("thread/list", params)
            .await?
            .map_err(|(_, m)| anyhow!("Codex couldn't list its sessions: {m}"))?;
        out.extend(
            page["data"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(found),
        );
        let next = page["nextCursor"]
            .as_str()
            .filter(|c| !c.is_empty())
            .map(String::from);
        if next.is_none() || next == cursor {
            return Ok(out);
        }
        cursor = next;
    }
}

pub async fn load(wanted: Wanted) -> Result<Loaded> {
    let Wanted {
        session,
        launch,
        tokens,
        ..
    } = wanted;
    crate::agents::codex::install::install(Box::new(drop)).await?;
    let mut rpc = client::open(&launch, tokens, &crate::paths::home()).await?;
    let loaded = load_in(&mut rpc, session, &launch.env).await;
    rpc.kill().await;
    loaded
}

async fn load_in(
    rpc: &mut client::Rpc,
    s: FoundSession,
    env: &[(String, String)],
) -> Result<Loaded> {
    let history = replay(&turns_of(rpc, &s.id).await?, env, s.updated_at);
    let title = if s.title.is_empty() {
        first_prompt(&history).unwrap_or_else(|| "Codex session".into())
    } else {
        s.title.clone()
    };
    Ok(Loaded {
        title,
        history,
        base: super::store_dir(),
        files: super::session_files(&s.id),
    })
}

async fn turns_of(rpc: &mut client::Rpc, session: &str) -> Result<Vec<Value>> {
    let mut turns = vec![];
    let mut cursor = Value::Null;
    loop {
        let page = rpc
            .call(
                "thread/turns/list",
                json!({
                    "threadId": session,
                    "itemsView": "full",
                    "sortDirection": "asc",
                    "limit": TURNS,
                    "cursor": cursor,
                }),
            )
            .await?
            .map_err(|(_, m)| anyhow!("Codex couldn't open the session: {m}"))?;
        turns.extend(page["data"].as_array().into_iter().flatten().cloned());
        let next = page["nextCursor"].clone();
        if !next.is_string() || next == cursor {
            return Ok(turns);
        }
        cursor = next;
    }
}

fn first_prompt(history: &[(i64, corra_proto::Event)]) -> Option<String> {
    history.iter().find_map(|(_, e)| {
        let corra_proto::Event::TurnStarted { input, .. } = e else {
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

fn replay(turns: &[Value], env: &[(String, String)], at: i64) -> Vec<(i64, corra_proto::Event)> {
    let (out_tx, mut seen) = mpsc::unbounded_channel::<AgentOut>();
    let (hub_tx, _) = mpsc::unbounded_channel();
    let (_, cmds) = mpsc::unbounded_channel();
    let ctx = SessionCtx {
        baseline: Default::default(),
        pulls: Default::default(),
        tokens: None,
        hub_url: String::new(),
        git_token: String::new(),
        git_proxy: None,
        managed: false,
        hub: hub_tx,
        sync: None,
        spec: corra_proto::StartSpec {
            thread: corra_proto::new_id(),
            project: None,
            agent: corra_proto::AgentKind::Codex,
            cwd: String::new(),
            extra_dirs: vec![],
            resume_session: None,
            settings: corra_proto::AgentSettings::default(),
            next_seq: 1,
            tools: vec![],
            repos: vec![],
            agent_env: env.to_vec(),
            account: None,
            resume_at: None,
            fork_of: None,
            context: None,
            shared: None,
            rules: String::new(),
            github_sign_in: false,
            images: Default::default(),
            agent_version: None,
            handoff: None,
        },
        cwd: std::path::PathBuf::new(),
        extra_dirs: vec![],
        out: Out::new(out_tx),
        cmds,
        initial: None,
    };
    let mut st = State::for_replay(&ctx);
    let mut history = vec![];
    for turn in turns {
        let input = stream::input_of_turn(turn);
        let native = turn["id"].as_str().filter(|id| !id.is_empty());
        let native = native.map(String::from);
        let turn_id = native
            .clone()
            .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
        Turns::start(
            &mut st.turns,
            &ctx.out,
            turn_id.clone(),
            input,
            &st.settings,
        );
        for item in turn["items"].as_array().into_iter().flatten() {
            stream::on_item_completed(&ctx, &mut st, item);
        }
        let failed = turn["status"] == "failed";
        let error = turn["error"]["message"].as_str().map(String::from);
        st.close_text(&ctx);
        st.turns.end(
            &ctx.out,
            if failed {
                corra_proto::TurnOutcome::Failed
            } else {
                corra_proto::TurnOutcome::Completed
            },
            Some(Default::default()),
            error,
            native,
            None,
        );
        let at = turn["startedAt"].as_f64().map_or(at, ms_of);
        while let Ok(o) = seen.try_recv() {
            if let AgentOut::Event(e) = o {
                history.push((at, without_usage(e)));
            }
        }
    }
    history
}

fn without_usage(mut e: corra_proto::Event) -> corra_proto::Event {
    if let corra_proto::Event::TurnCompleted { usage, .. } = &mut e {
        *usage = None;
    }
    e
}
