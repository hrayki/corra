use std::io::BufRead;
use std::path::Path;

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use super::client::Rpc;

const PAGE: usize = 100;

pub fn refusal(session: &str) -> Option<String> {
    let files = super::session_files(session);
    let own = files.iter().find(|p| {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        name.contains(session)
    })?;
    old_format(own).then(|| {
        "Codex saved this thread in its older format, which it can't rewind. Fork it from an earlier message instead."
            .into()
    })
}

fn old_format(rollout: &Path) -> bool {
    let Ok(file) = std::fs::File::open(rollout) else {
        return false;
    };
    let mut head = String::new();
    if std::io::BufReader::new(file).read_line(&mut head).is_err() {
        return false;
    }
    serde_json::from_str::<Value>(&head)
        .is_ok_and(|v| v["type"] == "session_meta" && v["payload"]["history_mode"] != "paginated")
}

pub async fn back_to(rpc: &mut Rpc, thread: &str, last: &str) -> Result<()> {
    let Some(next) = turn_after(rpc, thread, last).await? else {
        return Ok(());
    };
    rpc.call(
        "thread/revert",
        json!({ "threadId": thread, "beforeTurnId": next }),
    )
    .await?
    .map(drop)
    .map_err(|(_, m)| anyhow!("Codex couldn't rewind this conversation: {m}"))
}

async fn turn_after(rpc: &mut Rpc, thread: &str, last: &str) -> Result<Option<String>> {
    let mut later = None;
    let mut cursor = Value::Null;
    loop {
        let page = rpc
            .call(
                "thread/turns/list",
                json!({
                    "threadId": thread,
                    "itemsView": "notLoaded",
                    "sortDirection": "desc",
                    "limit": PAGE,
                    "cursor": cursor,
                }),
            )
            .await?
            .map_err(|(_, m)| anyhow!("Codex couldn't rewind this conversation: {m}"))?;
        for turn in page["data"].as_array().into_iter().flatten() {
            if turn["id"] == last {
                return Ok(later);
            }
            later = turn["id"].as_str().map(String::from);
        }
        let next = page["nextCursor"].clone();
        if !next.is_string() || next == cursor {
            bail!(
                "Codex couldn't rewind this conversation: it no longer has the turn to go back to"
            );
        }
        cursor = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_conversation_in_the_older_format_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("rollout.jsonl");
        for (head, old) in [
            (
                r#"{"type":"session_meta","payload":{"id":"a","history_mode":"paginated"}}"#,
                false,
            ),
            (
                r#"{"type":"session_meta","payload":{"id":"a","history_mode":"legacy"}}"#,
                true,
            ),
            (r#"{"type":"session_meta","payload":{"id":"a"}}"#, true),
        ] {
            std::fs::write(&file, format!("{head}\n{{}}\n")).unwrap();
            assert_eq!(old_format(&file), old, "{head}");
        }
        assert!(!old_format(&dir.path().join("gone.jsonl")));
    }
}
