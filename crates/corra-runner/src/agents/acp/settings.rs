use anyhow::{Result, bail};
use corra_proto::settings::{Models, fit};
use corra_proto::*;
use serde_json::json;

use super::asks::answer;
use super::{Acp, BYPASS, PLAN, State, absorb_choice_updates, announce, effort_for, mode_for};
use crate::agents::SessionCtx;

pub(super) async fn set_option(
    acp: &mut Acp,
    st: &mut State,
    config: &str,
    value: &str,
) -> Result<()> {
    let id = acp
        .request(
            "session/set_config_option",
            json!({ "sessionId": st.session, "configId": config, "value": value }),
        )
        .await?;
    st.pending.insert(id, json!({ "config": config }));
    Ok(())
}

pub(super) async fn set_option_wait(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    config: &str,
    value: &str,
    first: bool,
) -> Result<bool> {
    match acp
        .call(
            "session/set_config_option",
            json!({ "sessionId": st.session, "configId": config, "value": value }),
        )
        .await?
    {
        Ok(r) => {
            st.choices.read(&r);
            absorb_choice_updates(acp, st);
            Ok(true)
        }
        Err((_, m)) => {
            if first {
                tracing::warn!("{} didn't set {config} to {value}: {m}", st.agent.program());
            } else {
                ctx.out.event(Event::Notice {
                    level: NoticeLevel::Warning,
                    text: format!(
                        "{} didn't change its {}: {m}",
                        st.agent.kind().name(),
                        super::setting_name(Some(config))
                    ),
                });
            }
            Ok(false)
        }
    }
}

struct How {
    first: bool,
    await_reply: bool,
}

pub(super) fn refused(st: &State, mode: Option<&str>) -> Option<String> {
    let mode = st.choices.to_corra(mode?);
    let harness = HarnessInfo::of(st.agent.kind());
    if harness
        .mode(&mode)
        .is_some_and(|m| m.if_offered == Some(true))
    {
        return None;
    }
    let mut offered: Vec<String> = st.choices.mode_list().into_iter().map(|c| c.id).collect();
    if st.choices.mode_ids().is_empty() {
        offered.extend(harness.asking_mode().map(String::from));
    }
    corra_proto::settings::refusal(&harness, &mode, &offered)
}

fn offered_or_lower(ctx: &SessionCtx, st: &State, mode: String) -> Result<String> {
    let harness = HarnessInfo::of(st.agent.kind());
    let id = st.choices.to_corra(&mode);
    let maybe = harness
        .mode(&id)
        .is_some_and(|m| m.if_offered == Some(true));
    if !maybe {
        return Ok(mode);
    }
    let modes = st.choices.mode_list();
    let wanted = AgentSettings {
        permission_mode: Some(id),
        ..Default::default()
    };
    let models = Models {
        modes: &modes,
        ..Default::default()
    };
    let fitted = fit(&harness, &wanted, &harness, models)?;
    if !fitted.changes.is_empty() {
        for text in fitted.notices() {
            ctx.out.notice(NoticeLevel::Info, text);
        }
        ctx.out.event(Event::SettingsChanged {
            settings: fitted.settings.clone(),
        });
    }
    Ok(fitted.settings.permission_mode.unwrap_or(mode))
}

pub(super) async fn apply_settings(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    mut s: AgentSettings,
    first: bool,
) -> Result<()> {
    if let Some(mode) = s.permission_mode.take() {
        s.permission_mode = Some(offered_or_lower(ctx, st, mode)?);
    }
    if let Some(text) = refused(st, s.permission_mode.as_deref()) {
        bail!("{text}");
    }
    let how = How {
        first,
        await_reply: first || !st.turns.is_open(),
    };
    let mut changed = AgentSettings::default();
    let switched = apply_model(ctx, acp, st, &s, &how, &mut changed).await?;
    apply_effort(ctx, acp, st, &s, &how, switched.as_deref(), &mut changed).await?;
    let mode_changed = match &s.permission_mode {
        Some(p) => apply_mode(ctx, acp, st, p, &how, &mut changed).await?,
        None => false,
    };
    let mut normalized = s;
    if let Some(p) = normalized.permission_mode.take() {
        normalized.permission_mode = Some(st.choices.to_corra(&p));
    }
    st.settings.merge(&normalized);
    if !first && changed != AgentSettings::default() {
        ctx.out.event(Event::SettingsChanged { settings: changed });
        if mode_changed {
            announce(ctx, st);
        }
    }
    Ok(())
}

async fn set(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    how: &How,
    config: &str,
    value: &str,
) -> Result<bool> {
    if how.await_reply {
        set_option_wait(ctx, acp, st, config, value, how.first).await
    } else {
        set_option(acp, st, config, value).await?;
        Ok(true)
    }
}

async fn apply_model(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    s: &AgentSettings,
    how: &How,
    changed: &mut AgentSettings,
) -> Result<Option<String>> {
    let (Some(m), Some((id, list, now))) = (&s.model, st.choices.model.clone()) else {
        return Ok(None);
    };
    let wanted = (how.first || Some(m) != st.settings.model.as_ref())
        && m != &now
        && list.iter().any(|c| &c.id == m);
    if !wanted || !set(ctx, acp, st, how, &id, m).await? {
        return Ok(None);
    }
    changed.model = Some(m.clone());
    Ok(Some(m.clone()))
}

async fn apply_effort(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    s: &AgentSettings,
    how: &How,
    switched: Option<&str>,
    changed: &mut AgentSettings,
) -> Result<()> {
    let (Some(e), Some((id, list, now))) = (&s.effort, st.choices.effort.clone()) else {
        return Ok(());
    };
    let refreshed = switched.is_some_and(|m| {
        st.choices
            .model
            .as_ref()
            .is_some_and(|(_, _, cur)| cur == m)
    });
    let list = match switched {
        Some(m) if !refreshed => st.choices.efforts_of(m),
        _ => list,
    };
    let needed =
        refreshed || how.first || switched.is_some() || Some(e) != st.settings.effort.as_ref();
    if needed
        && let Some(v) = effort_for(e, &list)
        && ((!refreshed && switched.is_some()) || v != now)
        && set(ctx, acp, st, how, &id, &v).await?
    {
        changed.effort = Some(e.clone());
    }
    Ok(())
}

async fn apply_mode(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    p: &str,
    how: &How,
    changed: &mut AgentSettings,
) -> Result<bool> {
    let norm = st.choices.to_corra(p);
    if norm == BYPASS {
        if !how.first && st.bypass {
            return Ok(false);
        }
        enter_bypass(ctx, acp, st, how).await?;
        changed.permission_mode = Some(BYPASS.into());
        return Ok(true);
    }
    let cur = st
        .settings
        .permission_mode
        .as_deref()
        .map(|m| st.choices.to_corra(m));
    if !how.first && !st.bypass && cur.as_deref() == Some(norm.as_str()) {
        return Ok(false);
    }
    let was_bypass = st.bypass;
    if was_bypass {
        st.bypass = false;
        if acp.bypass_flag {
            st.needs_respawn = true;
        }
    }
    let native = mode_for(&norm, &st.choices.mode_ids());
    let collab = native.is_none() && norm == PLAN && st.choices.collab_plan().is_some();
    let collab_ok = set_collab(ctx, acp, st, collab, how.await_reply, how.first).await?;
    let now = if collab {
        collab_ok.then_some(Some(norm))
    } else if let Some(mode) = native {
        set_acp_mode(ctx, acp, st, &mode, how.await_reply, how.first)
            .await?
            .then_some(Some(norm))
    } else if was_bypass {
        Some(st.choices.mode_current().map(|m| st.choices.to_corra(&m)))
    } else {
        None
    };
    let Some(now) = now else {
        return Ok(false);
    };
    changed.permission_mode = now;
    Ok(true)
}

async fn enter_bypass(ctx: &SessionCtx, acp: &mut Acp, st: &mut State, how: &How) -> Result<()> {
    st.bypass = true;
    st.needs_respawn = false;
    set_collab(ctx, acp, st, false, how.await_reply, how.first).await?;
    let ids = st.choices.mode_ids();
    if let Some(full) = st
        .agent
        .bypass_mode()
        .filter(|m| ids.iter().any(|i| i == m))
    {
        set_acp_mode(ctx, acp, st, full, how.await_reply, how.first).await?;
    } else if st.choices.mode_current().as_deref() == Some(PLAN)
        && let Some(mode) = mode_for("acceptEdits", &ids).or_else(|| mode_for("default", &ids))
    {
        set_acp_mode(ctx, acp, st, &mode, how.await_reply, how.first).await?;
    }
    if !how.first {
        let open_tools: Vec<String> = st
            .asks
            .iter()
            .filter(|(_, a)| !a.question)
            .map(|(id, _)| id.clone())
            .collect();
        for id in open_tools {
            answer(ctx, acp, st, &id, RequestResponse::Allow { always: false }).await?;
        }
    }
    Ok(())
}

pub(super) async fn set_collab(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    plan: bool,
    await_reply: bool,
    first: bool,
) -> Result<bool> {
    let Some((id, list, now)) = st.choices.collab.clone() else {
        return Ok(false);
    };
    let want = if plan {
        PLAN.to_string()
    } else {
        match list.iter().find(|c| c.id != PLAN) {
            Some(c) => c.id.clone(),
            None => return Ok(false),
        }
    };
    if now == want {
        return Ok(true);
    }
    if !list.iter().any(|c| c.id == want) {
        return Ok(false);
    }
    let ok = if await_reply {
        set_option_wait(ctx, acp, st, &id, &want, first).await?
    } else {
        set_option(acp, st, &id, &want).await?;
        true
    };
    if ok && let Some(c) = st.choices.collab.as_mut() {
        c.2 = want;
    }
    Ok(ok)
}

pub(super) async fn set_acp_mode(
    ctx: &SessionCtx,
    acp: &mut Acp,
    st: &mut State,
    mode: &str,
    await_reply: bool,
    first: bool,
) -> Result<bool> {
    match st.choices.mode.clone() {
        Some((id, _, now)) if now != mode => {
            if await_reply {
                let ok = set_option_wait(ctx, acp, st, &id, mode, first).await?;
                if ok {
                    st.choices.mode_is(Some(mode.to_string()));
                }
                Ok(ok)
            } else {
                set_option(acp, st, &id, mode).await?;
                Ok(true)
            }
        }
        None if st.choices.mode_now.as_deref() != Some(mode) => {
            if await_reply {
                match acp
                    .call(
                        "session/set_mode",
                        json!({ "sessionId": st.session, "modeId": mode }),
                    )
                    .await?
                {
                    Ok(r) => {
                        st.choices.read(&r);
                        absorb_choice_updates(acp, st);
                        st.choices.mode_is(Some(mode.to_string()));
                        Ok(true)
                    }
                    Err((_, m)) => {
                        if first {
                            tracing::warn!("{} didn't set mode to {mode}: {m}", st.agent.program());
                        } else {
                            ctx.out.event(Event::Notice {
                                level: NoticeLevel::Warning,
                                text: format!("{} didn't change mode: {m}", st.agent.kind().name()),
                            });
                        }
                        Ok(false)
                    }
                }
            } else {
                let rid = acp
                    .request(
                        "session/set_mode",
                        json!({ "sessionId": st.session, "modeId": mode }),
                    )
                    .await?;
                st.pending.insert(rid, json!({ "mode": mode }));
                Ok(true)
            }
        }
        _ => Ok(true),
    }
}
