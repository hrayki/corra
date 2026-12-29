use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use serde_json::{Value, json};

use crate::hub::HubRef;
use crate::hub::rentals::{MOST_HOURS, Needs, Rental, Stage, Wanted, most, price};
use crate::manage::when;
use crate::rent::Host;

const ACTIONS: &[&str] = &["servers.list", "servers.rent", "servers.change"];
const HOUR_MS: i64 = 3_600_000;
const USUAL_DISK_GB: u32 = 80;

pub fn is_tool(action: &str) -> bool {
    ACTIONS.contains(&action)
}

pub async fn defs(hub: &HubRef) -> Vec<ToolDef> {
    if !hub.can_rent().await && hub.rentals().await.is_ok_and(|r| r.is_empty()) {
        return vec![];
    }
    let tool = |action: &str, description: &str, props: Value, required: &[&str]| ToolDef {
        action: action.into(),
        description: description.into(),
        input_schema: json!({ "type": "object", "properties": props, "required": required }),
    };
    let limit = hub.settings().max_rental_cost;
    vec![
        tool(
            "servers.list",
            "List the servers agents rented for this project: what each has and costs, when it's deleted, and the open threads on it.",
            json!({}),
            &[],
        ),
        tool(
            "servers.rent",
            &format!(
                "Rent a server by the hour for this project's heavy work, without asking the user. It costs the same busy or idle, so rent one when many threads or long builds and tests keep its CPUs busy for hours on end; for less, a fresh machine is cheaper. Corra picks the cheapest that fits, for at most {limit} dollars or euros in all, and wakes you when it's ready, usually in a few minutes; end your turn meanwhile. If the order fails, Corra orders nothing else: it tells you why and what the others charge, and you decide. Then start threads on it with threads.start: on its name, workspace fresh. It's deleted with everything on it when its hours are over, or an hour after the last open thread on it is settled, so have work pushed and settle threads that are done."
            ),
            json!({
                "name": { "type": "string", "description": "A short name for it, like swarm." },
                "cpus": { "type": "integer", "description": "At least this many." },
                "memory_gb": { "type": "number", "description": "At least this much." },
                "disk_gb": { "type": "integer", "description": format!("At least this much. Defaults to {USUAL_DISK_GB}.") },
                "from": { "type": "string", "enum": Host::ALL.map(Host::id), "description": "Only this company. Defaults to whichever is cheapest." },
                "hours": { "type": "integer", "description": format!("How long you need it, 1 to {MOST_HOURS}. Ending it early costs only the hours used.") }
            }),
            &["name", "cpus", "memory_gb", "hours"],
        ),
        tool(
            "servers.change",
            "Keep a rented server longer or shorter, or end it now. Ending it stops the agents on it and deletes everything there.",
            json!({
                "server": { "type": "string", "description": "Its name." },
                "hours": { "type": "integer", "description": format!("Delete it this many hours from now, 1 to {MOST_HOURS}.") },
                "end": { "type": "boolean", "description": "True to delete it now." }
            }),
            &["server"],
        ),
    ]
}

fn whole(input: &Value, key: &str, most: u32) -> Result<u32> {
    input[key]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| (1..=most).contains(n))
        .ok_or_else(|| anyhow!("{key} must be a whole number from 1 to {most}"))
}

pub async fn find(hub: &HubRef, p: &Project, name: &str) -> Result<(Rental, Server)> {
    let name = name.trim();
    let servers = hub.servers().await;
    for r in hub.rentals().await? {
        let named = servers
            .iter()
            .find(|s| s.id == r.server && s.name.eq_ignore_ascii_case(name));
        if let Some(s) = named
            && (p.trusted || r.wanted.project == p.id)
        {
            return Ok((r, s.clone()));
        }
    }
    bail!("this project has no rented server named {name}; servers.list shows them")
}

async fn shown(hub: &HubRef, r: &Rental, s: &Server) -> Result<Value> {
    let now = now_ms();
    let threads = hub.threads_on_server(r.server).await?;
    let mut v = json!({
        "server": s.name,
        "status": match r.stage {
            Stage::Ordered => "being set up",
            Stage::Ready | Stage::Ending if s.connected => "ready",
            Stage::Ready | Stage::Ending => "not connected",
        },
        "deleted_at": when(r.wanted.ends_at),
        "threads": threads.iter().map(|t| json!({ "thread": t.id, "title": t.title })).collect::<Vec<_>>(),
    });
    if let Some(x) = &s.rented {
        v["from"] = json!(x.label);
        v["price"] = json!(price(x));
        v["cost_so_far"] = json!(most(x, s.created_at, now));
        v["cost_at_most"] = json!(most(x, s.created_at, r.wanted.ends_at));
    }
    match &s.facts {
        Some(f) => {
            v["cpus"] = json!(f.cpus);
            v["memory_gb"] = json!((f.memory_mb + 512) / 1024);
            v["disk_gb"] = json!(f.disk_mb / 1024);
            v["disk_free_gb"] = json!(f.disk_free_mb / 1024);
        }
        None => {
            v["cpus"] = json!(r.wanted.needs.cpus);
            v["memory_gb"] = json!(r.wanted.needs.memory_gb);
        }
    }
    Ok(v)
}

pub async fn run(
    hub: &HubRef,
    caller: &Thread,
    p: &Project,
    action: &str,
    input: &Value,
) -> Result<Value> {
    match action {
        "servers.list" => {
            let servers = hub.servers().await;
            let mut out = vec![];
            for r in hub.rentals().await? {
                if let Some(s) = servers.iter().find(|s| s.id == r.server)
                    && (p.trusted || r.wanted.project == p.id)
                {
                    out.push(shown(hub, &r, s).await?);
                }
            }
            Ok(json!({ "servers": out }))
        }
        "servers.rent" => {
            let hours = whole(input, "hours", MOST_HOURS)?;
            let memory_gb = input["memory_gb"]
                .as_f64()
                .filter(|m| (1.0..=1024.0).contains(m))
                .ok_or_else(|| anyhow!("memory_gb must be a number from 1 to 1024"))?;
            let disk_gb = if input["disk_gb"].is_null() {
                USUAL_DISK_GB
            } else {
                whole(input, "disk_gb", 10_000)?
            };
            let wanted = Wanted {
                needs: Needs {
                    cpus: whole(input, "cpus", 256)?,
                    memory_gb,
                    disk_gb,
                },
                project: p.id,
                thread: Some(caller.id),
                ends_at: now_ms() + i64::from(hours) * HOUR_MS,
            };
            let name = input["name"].as_str().unwrap_or_default();
            let from = match input["from"].as_str() {
                Some(from) => Some(Host::parse(from)?),
                None => None,
            };
            let s = hub.rent_for_agent(wanted, from, name).await?;
            let (r, s) = find(hub, p, &s.name).await?;
            let mut v = shown(hub, &r, &s).await?;
            v["next"] = json!(
                "You're woken when it's ready, or when it couldn't be rented. End your turn, or go on with other work."
            );
            Ok(v)
        }
        "servers.change" => {
            let name = input["server"].as_str().unwrap_or_default();
            let (_, s) = find(hub, p, name).await?;
            if input["end"].as_bool().unwrap_or(false) {
                let on_it = caller.machine.is_some()
                    && hub
                        .threads_on_server(s.id)
                        .await?
                        .iter()
                        .any(|t| t.id == caller.id);
                if on_it {
                    bail!(
                        "you run on {}, so you can't end it; the thread that rented it can, or settle this one and it ends by itself",
                        s.name
                    );
                }
                hub.end_rental(s.id).await?;
                return Ok(json!({ "server": s.name, "ended": true }));
            }
            hub.change_rental(s.id, whole(input, "hours", MOST_HOURS)?)
                .await?;
            let (r, s) = find(hub, p, name).await?;
            shown(hub, &r, &s).await
        }
        _ => bail!("unknown tool {action}"),
    }
}
