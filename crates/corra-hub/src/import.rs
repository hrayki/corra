use anyhow::{Result, anyhow};
use corra_proto::reply::{Imported, SessionFile};
use corra_proto::runner::RunnerRequest;
use corra_proto::*;

use crate::hub::{HubRef, NewProject};

fn same_folder(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

async fn project_at(hub: &HubRef, machine: MachineId, cwd: &str) -> Option<Project> {
    hub.db().projects().await.ok()?.into_iter().find(|p| {
        p.default_machine == Some(machine) && p.path.as_deref().is_some_and(|x| same_folder(x, cwd))
    })
}

pub async fn sessions(hub: &HubRef, machine: MachineId) -> Result<Vec<SessionFile>> {
    let known: std::collections::HashSet<String> = hub
        .db()
        .threads()
        .await?
        .into_iter()
        .filter_map(|t| t.session_id)
        .collect();
    let list: Vec<SessionFile> = serde_json::from_value(
        hub.runner_request(machine, RunnerRequest::ClaudeSessions)
            .await?,
    )?;
    let mut out = Vec::new();
    for x in list
        .into_iter()
        .filter(|x| !known.contains(&x.id))
        .take(300)
    {
        out.push(SessionFile {
            project: project_at(hub, machine, &x.cwd).await.map(|p| p.id),
            ..x
        });
    }
    Ok(out)
}

fn folder_name(cwd: &str) -> String {
    std::path::Path::new(cwd)
        .file_name()
        .map(|n| {
            n.to_string_lossy().replace(
                |c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'),
                "-",
            )
        })
        .unwrap_or_else(|| "project".into())
}

pub async fn session(
    hub: &HubRef,
    machine: MachineId,
    session: &str,
    project: Option<ProjectId>,
) -> Result<Imported> {
    let chosen = match project {
        Some(id) => Some(
            hub.db()
                .project(id)
                .await?
                .filter(|p| p.default_machine == Some(machine) && p.path.is_some())
                .ok_or_else(|| anyhow!("that project has no folder on this machine"))?,
        ),
        None => None,
    };
    let v = hub
        .runner_request_timeout(
            machine,
            RunnerRequest::ImportSession {
                session: session.to_string(),
                cwd: chosen.as_ref().and_then(|p| p.path.clone()),
            },
            std::time::Duration::from_secs(120),
        )
        .await?;
    let cwd = v["cwd"].as_str().unwrap_or_default().to_string();
    let p = match chosen {
        Some(p) => p,
        None => match project_at(hub, machine, &cwd).await {
            Some(p) => p,
            None => {
                hub.create_project(NewProject {
                    name: folder_name(&cwd),
                    path: Some(cwd.clone()),
                    machine: Some(machine),
                    provider: Some("existing".into()),
                    ..Default::default()
                })
                .await?
            }
        },
    };
    let history: Vec<(i64, Event)> = serde_json::from_value(v["history"].clone())?;
    let now = now_ms();
    let mut events: Vec<StoredEvent> = history
        .into_iter()
        .enumerate()
        .map(|(i, (ts, event))| StoredEvent {
            seq: i as i64 + 1,
            ts: if ts > 0 { ts } else { now },
            event,
        })
        .collect();
    events.push(StoredEvent {
        seq: events.len() as i64 + 1,
        ts: now,
        event: Event::Notice {
            level: NoticeLevel::Info,
            text: "Brought in from Claude Code. The next message carries on the same session."
                .into(),
        },
    });
    let t = Thread {
        id: new_id(),
        project: p.id,
        title: v["title"]
            .as_str()
            .unwrap_or("Claude Code session")
            .to_string(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: Some(session.to_string()),
        cwd: crate::hub::Hub::project_cwd(&p),
        settings: AgentSettings {
            permission_mode: None,
            ..p.settings.clone()
        },
        status: ThreadStatus::Idle,
        last_seq: events.len() as i64,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: events.first().map(|e| e.ts).unwrap_or(now),
        updated_at: now,
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        nested: false,
        worktree: None,
    };
    for e in &mut events {
        hub.store_images(&mut e.event).await?;
    }
    hub.db().upsert_imported_thread(&t).await?;
    hub.db().insert_imported_events(t.id, events).await?;
    if let Some(stored) = hub.db().thread(t.id).await? {
        hub.publish_thread(&stored);
    }
    Ok(Imported {
        thread: t.id,
        project: p.id,
    })
}
