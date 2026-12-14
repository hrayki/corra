use anyhow::{Result, anyhow, bail};
use corra_proto::*;
use serde_json::{Value, json};

use super::{Reach, find_thread_scoped, text};
use crate::hub::HubRef;

pub async fn run(
    hub: &HubRef,
    caller: &Thread,
    from: &Project,
    here: MachineId,
    action: &str,
    input: &Value,
) -> Result<Value> {
    let t = find_thread_scoped(hub, &text(input, "thread")?, from, Reach::Control(caller)).await?;
    let path = input["path"].as_str().unwrap_or("").trim();
    match action {
        "files.list" => Ok(json!(hub.list_dir(t.id, path).await?)),
        "files.fetch" => fetch(hub, caller, here, &t, path).await,
        _ => bail!("unknown tool {action}"),
    }
}

async fn fetch(
    hub: &HubRef,
    caller: &Thread,
    here: MachineId,
    t: &Thread,
    path: &str,
) -> Result<Value> {
    if path.is_empty() {
        bail!("path is required");
    }
    let ticket = hub.prepare_download(t.id, path).await?;
    let (meta, body) = crate::downloads::open(hub, &ticket)
        .await
        .map_err(|(_, why)| anyhow!(why))?;
    let image = meta.content_type.starts_with("image/");
    let landed = hub
        .pass_upload(here, caller.id, meta.filename, body)
        .await?;
    let mut v = json!({ "path": landed.path, "size": landed.size, "from": t.title });
    if image {
        v["image"] = json!({ "path": landed.path });
    }
    Ok(v)
}
