use std::time::Duration;

use anyhow::{Result, anyhow};
use corra_proto::runner::AgentLaunch;
use corra_proto::*;
use serde_json::{Value, json};

use super::found::{detached, opened};
use super::settings::apply_settings;
use super::{Acp, AcpAgent, State, absorb_choice_updates, listed, prompt_usage};
use crate::agents::title::{Scratch, clean_title};
use crate::agents::{Listed, SessionCtx, Titled};

const ASKING_FOR: Duration = Duration::from_secs(90);

pub async fn title(
    agent: &'static dyn AcpAgent,
    prompt: String,
    launch: AgentLaunch,
) -> Result<Titled> {
    let name = agent.kind().name();
    let model = HarnessInfo::of(agent.kind())
        .title_model
        .ok_or_else(|| anyhow!("{name} has no model to title threads with"))?;
    let mut scratch = Scratch::new()?;
    tokio::time::timeout(ASKING_FOR, ask(agent, &mut scratch, model, prompt, launch))
        .await
        .unwrap_or_else(|_| Err(anyhow!("{name} took too long to title the thread")))
}

pub async fn choices(agent: &'static dyn AcpAgent, launch: AgentLaunch) -> Result<Listed> {
    let mut scratch = Scratch::new()?;
    let mut open = Open::start(agent, &mut scratch, launch).await?;
    let mut st = State::new(&open.ctx, agent, &[]);
    st.session.clone_from(&open.session);
    st.choices.read(&open.made);
    absorb_choice_updates(&mut open.acp, &mut st);
    let mut all = listed(&st);
    if agent.lists_efforts_by_model() {
        for model in &mut all.models {
            let settings = AgentSettings {
                model: Some(model.id.clone()),
                ..Default::default()
            };
            apply_settings(&open.ctx, &mut open.acp, &mut st, settings, true).await?;
            let efforts = st.choices.efforts_of(&model.id);
            model.efforts = (!efforts.is_empty()).then_some(efforts);
        }
    }
    open.acp.kill().await;
    Ok(all)
}

struct Open {
    ctx: SessionCtx,
    acp: Acp,
    made: Value,
    session: String,
}

impl Open {
    async fn start(
        agent: &'static dyn AcpAgent,
        scratch: &mut Scratch,
        launch: AgentLaunch,
    ) -> Result<Open> {
        let dir = scratch.path().to_path_buf();
        let (ctx, _seen) = detached(agent, dir.clone(), launch);
        let mut acp = opened(agent, &ctx).await?;
        match session_in(agent, &mut acp, &dir).await {
            Ok((made, session)) => {
                let forgotten = session.clone();
                scratch.on_drop(move |dir| agent.forget(dir, &forgotten));
                Ok(Open {
                    ctx,
                    acp,
                    made,
                    session,
                })
            }
            Err(e) => {
                acp.kill().await;
                Err(e)
            }
        }
    }
}

async fn session_in(
    agent: &'static dyn AcpAgent,
    acp: &mut Acp,
    dir: &std::path::Path,
) -> Result<(Value, String)> {
    let made = acp
        .call(
            "session/new",
            json!({ "cwd": dir.to_string_lossy(), "mcpServers": [] }),
        )
        .await?
        .map_err(|(_, m)| anyhow!("{} couldn't start a session: {m}", agent.kind().name()))?;
    let session = made["sessionId"]
        .as_str()
        .ok_or_else(|| anyhow!("{} started a session without an id", agent.kind().name()))?
        .to_string();
    Ok((made, session))
}

async fn ask(
    agent: &'static dyn AcpAgent,
    scratch: &mut Scratch,
    model: String,
    prompt: String,
    launch: AgentLaunch,
) -> Result<Titled> {
    let Open {
        ctx,
        mut acp,
        made,
        session,
    } = Open::start(agent, scratch, launch).await?;
    let titled = said(&ctx, &mut acp, agent, &made, &session, model, &prompt).await;
    acp.kill().await;
    titled
}

async fn said(
    ctx: &crate::agents::SessionCtx,
    acp: &mut Acp,
    agent: &'static dyn AcpAgent,
    made: &Value,
    session: &str,
    model: String,
    prompt: &str,
) -> Result<Titled> {
    let mut st = State::new(ctx, agent, &[]);
    st.session = session.to_string();
    st.choices.read(made);
    absorb_choice_updates(acp, &mut st);
    let settings = AgentSettings {
        model: Some(model.clone()),
        effort: Some("low".into()),
        permission_mode: None,
        account: None,
    };
    apply_settings(ctx, acp, &mut st, settings, true).await?;
    acp.early.clear();
    let r = acp
        .call(
            "session/prompt",
            json!({ "sessionId": session, "prompt": [{ "type": "text", "text": prompt }] }),
        )
        .await?
        .map_err(|(_, m)| anyhow!("{} couldn't title the thread: {m}", agent.kind().name()))?;
    let text = reply_text(acp.early.drain(..), session);
    let title =
        clean_title(&text).ok_or_else(|| anyhow!("{}'s title was empty", agent.kind().name()))?;
    Ok(Titled {
        title,
        models: vec![prompt_usage(agent, &r["usage"]).of_model(model)],
    })
}

fn reply_text(msgs: impl IntoIterator<Item = Value>, session: &str) -> String {
    msgs.into_iter()
        .filter(|m| {
            m["method"] == "session/update"
                && m["params"]["sessionId"] == session
                && m["params"]["update"]["sessionUpdate"] == "agent_message_chunk"
        })
        .filter_map(|m| {
            m["params"]["update"]["content"]["text"]
                .as_str()
                .map(String::from)
        })
        .collect()
}
