use std::collections::BTreeMap;

use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use serde_json::{Value, json};

use super::{find_machine, text, when};
use crate::hub::HubRef;

fn state(m: &Machine) -> &'static str {
    if m.sleeping {
        return "going to sleep";
    }
    match m.status {
        MachineStatus::Connected => "awake",
        MachineStatus::Asleep => "asleep",
        MachineStatus::Creating => "starting",
        MachineStatus::Offline => "not answering",
        MachineStatus::Failed => "failed",
        MachineStatus::Destroying => "being removed",
        MachineStatus::Destroyed => "removed",
    }
}

pub async fn list(hub: &HubRef) -> Result<Value> {
    let projects = hub.projects().await?;
    let settings = hub.settings();
    let mut in_use_per_project: BTreeMap<String, usize> =
        projects.iter().map(|p| (p.name.clone(), 0)).collect();
    let mut in_use_total = 0;
    let mut out = vec![];
    let build = crate::files::runner_build();
    for mut m in hub.db().machines().await? {
        if m.status == MachineStatus::Destroyed {
            continue;
        }
        if crate::providers::counts_toward_temporary_limit(&m) {
            in_use_total += 1;
            if let Some(name) = m
                .project
                .and_then(|id| projects.iter().find(|p| p.id == id))
                .map(|p| p.name.clone())
            {
                *in_use_per_project.entry(name).or_default() += 1;
            }
        }
        hub.decorate_machine(&mut m);
        let recent = hub.machine_health(m.id);
        let mut v = json!({
            "name": m.name,
            "status": state(&m),
            "project": m.project.and_then(|p| projects.iter().find(|x| x.id == p)).map(|p| p.name.clone()),
            "provider": m.provider,
            "kind": m.kind,
            "size": m.size,
            "disk_gb": m.disk_gb,
        });
        super::drop_nulls(&mut v);
        if m.ephemeral {
            v["fresh"] = json!(true);
            if let Some(at) = m.expires_at {
                v["expires"] = json!(when(at));
            }
        }
        if let Some(at) = m.last_seen {
            v["last_seen"] = json!(when(at));
        }
        if m.status == MachineStatus::Connected {
            let woke = hub.db().machine_since(m.id).await?.awake;
            if let Some(at) = woke.or(recent.connected) {
                v["awake_since"] = json!(when(at));
            }
        }
        if let (Some(want), Some(have)) = (
            build.as_deref(),
            m.info.as_ref().and_then(|i| i.runner_build.as_deref()),
        ) {
            v["runner_current"] = json!(have == want);
        }
        if m.update_pending {
            v["runner_update_waiting"] = json!(true);
        }
        if let Some(at) = recent.last_drop {
            v["disconnects_last_hour"] = json!(recent.drops);
            v["last_disconnect"] = json!(when(at));
        }
        if let Some((at, error)) = recent.error {
            v["last_error"] = json!({ "at": when(at), "error": error });
        }
        out.push(v);
    }
    Ok(json!({
        "machines": out,
        "temporary_machines": {
            "limit_per_project": settings.max_temporary_machines_per_project,
            "limit_total": settings.max_temporary_machines_total,
            "in_use_per_project": in_use_per_project,
            "in_use_total": in_use_total,
        }
    }))
}

async fn sleeper(hub: &HubRef, input: &Value) -> Result<(Machine, ProjectId)> {
    let m = find_machine(hub, &text(input, "machine")?).await?;
    if hub
        .db()
        .phone_machine()
        .await?
        .is_some_and(|p| p.id == m.id)
    {
        bail!(
            "{} is the phone; phone.stop puts it to sleep and phone.start wakes it",
            m.name
        );
    }
    if hub.paired(&m) {
        bail!(
            "{} is a paired computer, which Corra doesn't sleep or wake",
            m.name
        );
    }
    let p = m
        .project
        .ok_or_else(|| anyhow!("{} belongs to no project", m.name))?;
    if m.ephemeral {
        return Ok((m, p));
    }
    let current = hub
        .db()
        .machines()
        .await?
        .into_iter()
        .filter(|x| x.project == Some(p) && !x.ephemeral && x.status != MachineStatus::Destroyed)
        .max_by_key(|x| x.created_at);
    if let Some(c) = current.filter(|c| c.id != m.id) {
        bail!(
            "{} is an old machine of its project, which runs on {} now",
            m.name,
            c.name
        );
    }
    Ok((m, p))
}

pub async fn sleep(hub: &HubRef, input: &Value) -> Result<Value> {
    let (m, p) = sleeper(hub, input).await?;
    let asked = now_ms();
    if m.ephemeral {
        crate::lifecycle::sleep_machine(
            hub,
            m.id,
            Some("The machine was put to sleep. Send a message to wake it."),
        )
        .await?;
    } else {
        hub.sleep_project(p).await?;
    }
    let mut now = hub.db().machine(m.id).await?.unwrap_or(m);
    hub.decorate_machine(&mut now);
    let mut done = json!({ "machine": now.name, "status": state(&now) });
    if matches!(
        now.status,
        MachineStatus::Destroying | MachineStatus::Destroyed
    ) {
        done["note"] = json!(
            "Corra removed it rather than putting it to sleep; machines.wake starts a new machine"
        );
        return Ok(done);
    }
    if now.status == MachineStatus::Asleep || now.sleeping {
        return Ok(done);
    }
    let error = hub
        .machine_health(now.id)
        .error
        .filter(|(at, _)| *at >= asked)
        .map(|(_, e)| format!(": {e}"));
    bail!(
        "{} is still {}{}",
        now.name,
        state(&now),
        error.unwrap_or_default()
    )
}

pub async fn wake(hub: &HubRef, input: &Value) -> Result<Value> {
    let (m, p) = sleeper(hub, input).await?;
    let woke = if m.ephemeral {
        let project = hub
            .db()
            .project(p)
            .await?
            .ok_or_else(|| anyhow!("{}'s project was deleted", m.name))?;
        let woke = hub
            .providers()
            .ensure_ephemeral(hub, &project, m.id)
            .await?;
        hub.used_beyond_compacting(woke);
        hub.touch_machine(woke);
        woke
    } else {
        hub.wake_project(p).await?
    };
    let name = hub.db().machine(woke).await?.map_or(m.name, |w| w.name);
    Ok(json!({ "awake": name }))
}
