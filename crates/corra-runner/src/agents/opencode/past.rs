use std::path::Path;
use std::time::Duration;

use anyhow::{Result, anyhow};
use corra_core::notes::NOTE;
use corra_proto::reply::FoundSession;
use corra_proto::runner::AgentLaunch;
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::events::{Place, Scope};
use super::native::{NAME, State, session_path};
use super::server::{Link, Refused, Server};
use super::{Opencode, tools};
use crate::agents::session::Out;
use crate::agents::{AgentOut, Harness, Loaded, SessionLost, Wanted};

const PAGE: &str = "200";
const MARKED_WITHIN: u32 = 10;

struct Pages<'a> {
    server: &'a Server,
    path: String,
    query: Vec<(&'a str, &'a str)>,
    cursor: Option<String>,
    over: bool,
}

impl<'a> Pages<'a> {
    fn of(server: &'a Server, path: String, query: Vec<(&'a str, &'a str)>) -> Pages<'a> {
        Pages {
            server,
            path,
            query,
            cursor: None,
            over: false,
        }
    }

    async fn next(&mut self) -> Result<Option<Vec<Value>>, Refused> {
        if self.over {
            return Ok(None);
        }
        let mut query = self.query.clone();
        if let Some(cursor) = &self.cursor {
            query.retain(|(k, _)| *k != "order");
            query.push(("cursor", cursor));
        }
        let page = self.server.get(&self.path, &query).await?;
        let next = page["cursor"]["next"].as_str().map(String::from);
        self.over = next.is_none() || next == self.cursor;
        self.cursor = next;
        let rows = page["data"].as_array().cloned().unwrap_or_default();
        self.over |= rows.is_empty();
        Ok(Some(rows))
    }
}

fn messages<'a>(server: &'a Server, session: &str, kind: Option<&'a str>) -> Pages<'a> {
    let mut query = vec![("order", "asc"), ("limit", PAGE)];
    query.extend(kind.map(|k| ("type", k)));
    Pages::of(server, session_path(session, "/message"), query)
}

async fn ends(st: &State) -> Result<Vec<String>, Refused> {
    let mut pages = messages(&st.link.server, &st.session, Some("idle"));
    let mut out = vec![];
    while let Some(rows) = pages.next().await? {
        out.extend(
            rows.iter()
                .filter_map(|m| m["id"].as_str().map(String::from)),
        );
    }
    Ok(out)
}

pub(super) async fn marker(st: &State) -> Option<String> {
    match ends(st).await {
        Ok(ends) => Some(format!("{}@{}", ends.last()?, ends.len())),
        Err(e) => {
            tracing::warn!("couldn't mark where this turn ended: {e}");
            None
        }
    }
}

pub(super) async fn marker_after(st: &State) -> Option<String> {
    let mut now = marker(st).await;
    for _ in 0..MARKED_WITHIN {
        if now != st.marker {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        now = marker(st).await;
    }
    now
}

fn marked<'a>(ends: &'a [String], at: &str) -> Option<&'a String> {
    let (id, nth) = at.split_once('@')?;
    let nth: usize = nth.parse().ok()?;
    ends.iter()
        .find(|e| *e == id)
        .or_else(|| ends.get(nth.checked_sub(1)?))
}

pub(super) async fn after(st: &State, at: &str) -> Result<Option<String>> {
    let said = |e: Refused| SessionLost(format!("{NAME} couldn't read this conversation: {e}"));
    let ends = ends(st).await.map_err(said)?;
    let end = marked(&ends, at).ok_or_else(|| {
        SessionLost(format!(
            "{NAME} no longer has the turn to go back to in this conversation"
        ))
    })?;
    let mut pages = messages(&st.link.server, &st.session, None);
    let mut found = false;
    while let Some(rows) = pages.next().await.map_err(said)? {
        for m in rows {
            if found {
                return Ok(m["id"].as_str().map(String::from));
            }
            found = m["id"] == end.as_str();
        }
    }
    Ok(None)
}

pub(super) async fn back_to(st: &State, at: &str) -> Result<()> {
    let Some(next) = after(st, at).await? else {
        return Ok(());
    };
    let server = &st.link.server;
    let said = |e: Refused| SessionLost(format!("{NAME} couldn't rewind this conversation: {e}"));
    let body = json!({ "messageID": next, "files": false });
    server
        .post(&st.path("/revert/stage"), body)
        .await
        .map_err(said)?;
    server
        .post(&st.path("/revert/commit"), json!({}))
        .await
        .map_err(said)?;
    Ok(())
}

fn untitled(title: &str) -> bool {
    title.is_empty() || title.starts_with("New session - ")
}

fn found(s: &Value) -> Option<FoundSession> {
    let title = s["title"].as_str().unwrap_or_default().trim();
    let at = s["time"]["updated"].as_f64().unwrap_or(0.0);
    Some(FoundSession {
        agent: AgentKind::Opencode,
        id: s["id"].as_str()?.to_string(),
        cwd: s["location"]["directory"].as_str()?.to_string(),
        title: if untitled(title) {
            String::new()
        } else {
            title.to_string()
        },
        updated_at: at as i64,
        repo: None,
    })
}

pub(super) async fn sessions(link: &Link) -> Result<Vec<FoundSession>> {
    let query = vec![("order", "desc"), ("limit", PAGE), ("parentID", "null")];
    let mut pages = Pages::of(&link.server, "/api/session".into(), query);
    let mut out = vec![];
    while let Some(rows) = pages.next().await? {
        out.extend(rows.iter().filter_map(found));
    }
    Ok(out)
}

pub(super) async fn load(link: &Link, wanted: Wanted) -> Result<Loaded> {
    let (s, dir) = (wanted.session, wanted.dir);
    let failed = |e: Refused| anyhow!("{NAME} couldn't open the session: {e}");
    let mut pages = messages(&link.server, &s.id, None);
    let mut all = vec![];
    while let Some(rows) = pages.next().await.map_err(failed)? {
        all.extend(rows);
    }
    let history: Vec<(i64, Event)> = replay(&dir, &all)
        .into_iter()
        .map(|e| (s.updated_at, e))
        .collect();
    let title = if s.title.is_empty() {
        first_prompt(&history).unwrap_or_else(|| format!("{NAME} session"))
    } else {
        s.title
    };
    Ok(Loaded {
        title,
        history,
        base: Opencode.session_base(&dir),
        files: Opencode.session_files(&dir, &s.id),
    })
}

fn first_prompt(history: &[(i64, Event)]) -> Option<String> {
    history.iter().find_map(|(_, e)| {
        let Event::TurnStarted { input, .. } = e else {
            return None;
        };
        let typed = corra_core::find::typed(input);
        let line = typed.lines().map(str::trim).find(|l| !l.is_empty())?;
        Some(line.chars().take(80).collect())
    })
}

fn replay(folder: &Path, messages: &[Value]) -> Vec<Event> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut p = Past {
        out: Out::new(tx),
        folder,
        turn: None,
        scope: Scope::default(),
        ends: 0,
    };
    for m in messages {
        p.message(m);
    }
    p.end(TurnOutcome::Completed, None);
    drop(p);
    let mut events = vec![];
    while let Ok(out) = rx.try_recv() {
        if let AgentOut::Event(e) = out {
            events.push(e);
        }
    }
    events
}

pub(super) fn steps(m: &Value) -> Vec<(&'static str, Value)> {
    let whole = !m["time"]["completed"].is_null();
    let id = &m["id"];
    let mut out = vec![(
        "session.step.started",
        json!({ "assistantMessageID": id, "model": m["model"] }),
    )];
    let (mut texts, mut thoughts) = (0, 0);
    for part in m["content"].as_array().into_iter().flatten() {
        let said = |nth: &mut u64| {
            let data = json!({ "assistantMessageID": id, "ordinal": *nth, "text": part["text"] });
            *nth += 1;
            data
        };
        match part["type"].as_str().unwrap_or_default() {
            "text" if whole => out.push(("session.text.ended", said(&mut texts))),
            "reasoning" if whole => out.push(("session.reasoning.ended", said(&mut thoughts))),
            "tool" => out.extend(tools::as_events(part)),
            _ => {}
        }
    }
    if whole {
        let ended = json!({
            "assistantMessageID": id,
            "tokens": m["tokens"],
            "finish": m["finish"],
        });
        out.push(("session.step.ended", ended));
    }
    out
}

struct Past<'a> {
    out: Out,
    folder: &'a Path,
    turn: Option<String>,
    scope: Scope,
    ends: usize,
}

impl Past<'_> {
    fn message(&mut self, m: &Value) {
        match m["type"].as_str().unwrap_or_default() {
            "user" => self.asked(m["text"].as_str().unwrap_or_default()),
            "assistant" => self.answered(m),
            "idle" => {
                self.ends += 1;
                let marker = m["id"].as_str().map(|id| format!("{id}@{}", self.ends));
                let outcome = match m["outcome"].as_str() {
                    Some("failed") => TurnOutcome::Failed,
                    Some("interrupted") => TurnOutcome::Interrupted,
                    _ => TurnOutcome::Completed,
                };
                self.end(outcome, marker);
            }
            "compaction" => self.compacted(m),
            _ => {}
        }
    }

    fn asked(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() || text.starts_with(NOTE) {
            return;
        }
        let input = vec![InputPart::Text { text: text.into() }];
        let id = uuid::Uuid::now_v7().to_string();
        if let Some(turn) = &self.turn {
            self.out.user_message(turn, &id, input);
            return;
        }
        self.out.event(Event::TurnStarted {
            turn: id.clone(),
            input: input.clone(),
            settings: AgentSettings::default(),
            cause: None,
        });
        self.out.user_message(&id, &id, input);
        self.turn = Some(id);
    }

    fn open(&mut self) -> String {
        if let Some(turn) = &self.turn {
            return turn.clone();
        }
        let turn = uuid::Uuid::now_v7().to_string();
        self.out.event(Event::TurnStarted {
            turn: turn.clone(),
            input: vec![],
            settings: AgentSettings::default(),
            cause: Some("Continued on its own.".into()),
        });
        self.turn = Some(turn.clone());
        turn
    }

    fn answered(&mut self, m: &Value) {
        let turn = self.open();
        let at = Place {
            out: &self.out,
            folder: self.folder,
            turn,
        };
        for (kind, data) in steps(m) {
            self.scope.step(&at, kind, &data);
        }
    }

    fn compacted(&mut self, m: &Value) {
        let turn = self.open();
        let error = m["error"]["message"].as_str().map(String::from);
        let item = Item {
            id: format!("compact:{}", m["id"].as_str().unwrap_or_default()),
            parent: None,
            body: ItemBody::Compaction {
                trigger: m["reason"].as_str().map(String::from),
                pre_tokens: None,
                post_tokens: None,
                duration_ms: None,
                error,
            },
        };
        self.out.completed(turn, item);
    }

    fn end(&mut self, outcome: TurnOutcome, marker: Option<String>) {
        let Some(turn) = self.turn.take() else {
            return;
        };
        let at = Place {
            out: &self.out,
            folder: self.folder,
            turn: turn.clone(),
        };
        self.scope.close(&at, ToolStatus::Completed);
        self.out.event(Event::TurnCompleted {
            turn,
            outcome,
            usage: None,
            error: None,
            anchor: marker,
            resets_at: None,
            summary: None,
            session_lost: false,
        });
    }
}

pub(super) fn alone(launch: AgentLaunch, folder: &Path) -> crate::agents::SessionCtx {
    crate::agents::acp::found::detached(&Opencode, folder.to_path_buf(), launch).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_conversation_comes_back_with_its_steps_and_where_turns_ended() {
        let messages = [
            json!({ "id": "u1", "type": "user", "text": "Look" }),
            json!({ "id": "n1", "type": "synthetic", "text": "for the agent only" }),
            json!({ "id": "a1", "type": "assistant", "time": { "completed": 2 }, "content": [
                { "type": "reasoning", "text": "Hm" },
                { "type": "tool", "id": "c1", "name": "shell", "state": {
                    "status": "completed", "input": { "command": "ls" },
                    "content": [{ "type": "text", "text": "a.txt" }], "metadata": { "exit": 0 } } },
                { "type": "text", "text": "One file." } ] }),
            json!({ "id": "i1", "type": "idle", "outcome": "succeeded" }),
            json!({ "id": "u2", "type": "user", "text": "[corra] The repo moved." }),
            json!({ "id": "u3", "type": "user", "text": "Stop" }),
            json!({ "id": "i2", "type": "idle", "outcome": "interrupted" }),
        ];
        let events = replay(Path::new("/w"), &messages);
        let mut told = vec![];
        for e in &events {
            if let Event::TurnCompleted {
                outcome, anchor, ..
            } = e
            {
                told.push(format!("{outcome:?} {}", anchor.as_deref().unwrap()));
            }
            let Event::ItemCompleted { item, .. } = e else {
                continue;
            };
            if let ItemBody::UserMessage { content } = &item.body {
                told.push(corra_core::find::typed(content));
            } else if let ItemBody::AgentMessage { text } | ItemBody::Reasoning { text } =
                &item.body
            {
                told.push(text.clone());
            } else if let ItemBody::ToolCall { name, output, .. } = &item.body {
                told.push(format!("{name}: {}", output.as_ref().unwrap().text));
            }
        }
        assert_eq!(
            told,
            [
                "Look",
                "Hm",
                "Bash: a.txt",
                "One file.",
                "Completed i1@1",
                "Stop",
                "Interrupted i2@2",
            ]
        );
    }

    #[test]
    fn a_turn_is_found_by_its_place_once_a_fork_gave_its_messages_new_ids() {
        let ends = ["a", "b", "c"].map(String::from);
        assert_eq!(marked(&ends, "b@2").unwrap(), "b");
        assert_eq!(marked(&ends, "gone@2").unwrap(), "b");
        assert_eq!(marked(&ends, "gone@4"), None);
        assert_eq!(marked(&ends, "gone@0"), None);
        assert_eq!(marked(&ends, "not one of ours"), None);
    }
}
