use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use corra_proto::settings::Change;
use corra_proto::*;
use rusqlite::{OptionalExtension, params};

use super::moving::lock_of;
use super::{Background, Hub};
use crate::manage::read::what;

const HANDOFF_CHARS: usize = 48_000;
const MESSAGE_CHARS: usize = 12_000;
const STEP_CHARS: usize = 200;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Epoch {
    pub(super) since: i64,
    pub(super) handoff_from: Option<i64>,
}

struct Worked {
    agent: AgentKind,
    since: i64,
}

struct Told {
    asked: String,
    lines: Vec<String>,
}

fn cut(text: &str, max: usize) -> String {
    let text = text.trim();
    let total = text.chars().count();
    if total <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max).collect();
    format!("{head}… [cut at {max} of {total} characters]")
}

fn asked(input: &[InputPart]) -> String {
    let parts: Vec<String> = input
        .iter()
        .map(|p| match p {
            InputPart::Dictated => "[dictated]".into(),
            InputPart::Sender { .. } => p.sender_line().unwrap_or_default(),
            InputPart::Text { text } => text.clone(),
            InputPart::StoredImage(i) => format!("[image {}]", i.name.as_deref().unwrap_or("")),
            InputPart::File { name, path, .. } => format!("[file {name}: {path}]"),
        })
        .collect();
    cut(&parts.join("\n"), MESSAGE_CHARS)
}

fn step(item: &Item) -> Option<String> {
    if item.parent.is_some() {
        return None;
    }
    match &item.body {
        ItemBody::AgentMessage { text } => Some(cut(text, MESSAGE_CHARS)),
        ItemBody::UserMessage { content } => Some(format!("User, meanwhile: {}", asked(content))),
        ItemBody::ToolCall {
            name,
            input,
            status,
            ..
        } => {
            let failed = if *status == ToolStatus::Failed {
                " (failed)"
            } else {
                ""
            };
            let line = what(input).replace('\n', " ");
            Some(format!("- {name}: {}{failed}", cut(&line, STEP_CHARS)))
        }
        ItemBody::Todos { todos } => {
            let lines: Vec<String> = todos
                .iter()
                .map(|t| format!("  [{}] {}", t.status, cut(&t.content, STEP_CHARS)))
                .collect();
            Some(format!("- To-do list:\n{}", lines.join("\n")))
        }
        ItemBody::Reasoning { .. }
        | ItemBody::TaskResult { .. }
        | ItemBody::AgentInfo { .. }
        | ItemBody::Download { .. }
        | ItemBody::Shown { .. }
        | ItemBody::Compaction { .. } => None,
    }
}

fn told(events: &[StoredEvent]) -> Option<Told> {
    let mut out: Option<Told> = None;
    for e in events {
        if let Event::TurnStarted { input, .. } = &e.event {
            out.get_or_insert_with(|| Told {
                asked: asked(input),
                lines: vec![],
            });
        } else if let Event::ItemCompleted { turn, item } = &e.event
            && item.id != format!("{turn}:input")
            && let (Some(t), Some(line)) = (&mut out, step(item))
        {
            t.lines.push(line);
        }
    }
    out
}

impl Told {
    fn within(&self, room: usize) -> String {
        let head = format!("## User\n{}\n\n## Agent\n", self.asked);
        let mut left = room.saturating_sub(head.chars().count());
        let mut kept = vec![];
        for line in self.lines.iter().rev() {
            let size = line.chars().count() + 1;
            if size > left {
                break;
            }
            left -= size;
            kept.push(line.as_str());
        }
        kept.reverse();
        let lost = self.lines.len() - kept.len();
        let gap = if lost > 0 {
            format!("[{lost} earlier steps of this turn are left out]\n")
        } else {
            String::new()
        };
        format!("{head}{gap}{}", kept.join("\n"))
    }

    fn size(&self) -> usize {
        self.asked.chars().count()
            + self
                .lines
                .iter()
                .map(|l| l.chars().count() + 1)
                .sum::<usize>()
            + 24
    }
}

impl Hub {
    pub(super) async fn epoch(&self, thread: ThreadId) -> Result<Epoch> {
        self.db
            .read(move |c| {
                c.query_row(
                    "SELECT since, handoff_from FROM agent_epochs WHERE thread = ?1",
                    [thread.to_string()],
                    |r| {
                        Ok(Epoch {
                            since: r.get(0)?,
                            handoff_from: r.get(1)?,
                        })
                    },
                )
                .optional()
            })
            .await
            .map(Option::unwrap_or_default)
    }

    pub async fn switch_agent(
        self: &Arc<Self>,
        thread: ThreadId,
        agent: AgentKind,
        settings: AgentSettings,
    ) -> Result<()> {
        if let Some(account) = settings.other_account() {
            self.account_login(agent, account).await?;
        }
        let guard = lock_of(&self.sends, thread).await;
        let t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        if t.agent == agent {
            drop(guard);
            return self.update_settings(thread, settings).await;
        }
        self.refuse_while_busy(thread).await?;
        if self.background(thread) != Background::default() {
            bail!(
                "{} still has work running in the background; stop it or let it finish, then switch",
                t.agent.name()
            );
        }
        let (carried, freer) = self.carried_over(agent, &t).await?;
        let mut wanted = carried.settings;
        wanted.merge(&settings);
        let changes: Vec<Change> = carried
            .changes
            .into_iter()
            .filter(|c| match c {
                Change::Model { .. } => false,
                Change::Effort { .. } => settings.effort.is_none(),
                Change::Mode { .. } => settings.permission_mode.is_none(),
            })
            .collect();
        let fitted = self.fit_after(agent, wanted, changes, None).await?;
        let (from, next) = (t.agent, fitted.settings.clone());
        let left = serde_json::to_string(&t.settings)?;
        let mut said: Vec<String> = freer
            .filter(|_| settings.permission_mode.is_none())
            .into_iter()
            .collect();
        said.extend(fitted.notices());
        self.db
            .write(move |tx| -> rusqlite::Result<()> {
                let id = thread.to_string();
                let (last, since, pending): (i64, i64, Option<i64>) = tx.query_row(
                    "SELECT t.last_seq, COALESCE(e.since, 0), e.handoff_from
                     FROM threads t LEFT JOIN agent_epochs e ON e.thread = t.id WHERE t.id = ?1",
                    [&id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?;
                let worked = last_worked(tx, thread)?.unwrap_or(Worked { agent: from, since });
                if let Some(session) = &t.session_id {
                    tx.execute(
                        "INSERT OR REPLACE INTO parked_sessions (thread, agent, session, seq, settings) VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![id, from.as_str(), session, pending.unwrap_or(last), left],
                    )?;
                }
                let back: Option<(String, i64)> = tx
                    .query_row(
                        "DELETE FROM parked_sessions WHERE thread = ?1 AND agent = ?2 RETURNING session, seq",
                        params![id, agent.as_str()],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let since = match &back {
                    Some(_) if worked.agent == agent => worked.since,
                    Some(_) | None => last,
                };
                let (session, seen) = match back {
                    Some((session, seq)) => (Some(session), seq),
                    None => (None, 0),
                };
                corra_core::threads::modify_thread(tx, thread, |t| {
                    t.settings = next;
                    t.session_id = session;
                    true
                })?;
                tx.execute(
                    "UPDATE threads SET agent = ?2, resume_at = NULL, fork_session = NULL, fork_message = NULL,
                       fork_thread = NULL WHERE id = ?1",
                    params![id, agent.as_str()],
                )?;
                begin_epoch(tx, thread, since, (seen < last).then_some(seen))?;
                leave_unsaid(tx, thread, Some(worked).filter(|w| w.agent != agent), &said)
            })
            .await?;
        drop(guard);
        crate::schedule::cancel_continue(self, thread).await;
        self.publish_thread(thread).await;
        self.swap_context(thread, from, agent).await;
        Ok(())
    }

    pub(super) async fn say_with_next(&self, thread: ThreadId, said: Vec<String>) -> Result<()> {
        self.db
            .write(move |tx| {
                let worked = last_worked(tx, thread)?;
                leave_unsaid(tx, thread, worked, &said)
            })
            .await
    }

    pub(super) async fn tell_unsaid(&self, t: &Thread) -> Result<()> {
        let thread = t.id;
        let left: Option<(Option<String>, String)> = self
            .db
            .write(move |tx| {
                tx.query_row(
                    "DELETE FROM unsaid WHERE thread = ?1 RETURNING agent, said",
                    [thread.to_string()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
            })
            .await?;
        let Some((agent, said)) = left else {
            return Ok(());
        };
        let from = agent.as_deref().and_then(AgentKind::parse);
        let said: Vec<String> = from
            .map(|a| format!("Switched from {} to {}.", a.name(), t.agent.name()))
            .into_iter()
            .chain(serde_json::from_str::<Vec<String>>(&said)?)
            .collect();
        self.hub_notice(thread, NoticeLevel::Info, said.join(" "))
            .await;
        Ok(())
    }

    async fn left_with(&self, thread: ThreadId, agent: AgentKind) -> Result<Option<AgentSettings>> {
        let left: Option<String> = self
            .db
            .read(move |c| {
                c.query_row(
                    "SELECT settings FROM parked_sessions WHERE thread = ?1 AND agent = ?2",
                    params![thread.to_string(), agent.as_str()],
                    |r| r.get(0),
                )
                .optional()
            })
            .await?;
        Ok(left.map(|s| serde_json::from_str(&s)).transpose()?)
    }

    async fn carried_over(
        &self,
        agent: AgentKind,
        t: &Thread,
    ) -> Result<(settings::Fitted, Option<String>)> {
        if let Some(left) = self.left_with(t.id, agent).await? {
            return Ok((self.fit_settings(agent, &left, agent, None).await?, None));
        }
        let e = match self.fit_settings(agent, &t.settings, t.agent, None).await {
            Ok(fitted) => return Ok((fitted, None)),
            Err(e) => e,
        };
        let new = agent.harness();
        let usual = AgentSettings {
            permission_mode: Some(new.default_mode.clone()),
            effort: t.settings.effort.clone(),
            ..Default::default()
        };
        let fitted = self.fit_settings(agent, &usual, agent, None).await?;
        tracing::info!(thread = %t.id, "switched to the new agent's usual mode: {e:#}");
        let mode = new
            .mode(&new.default_mode)
            .map_or(new.default_mode.clone(), |m| m.name.clone());
        let said = format!(
            "Runs in {mode}, because {} has no mode as careful as the one before.",
            new.name
        );
        Ok((fitted, Some(said)))
    }

    pub(super) async fn start_over(&self, thread: ThreadId) -> Result<()> {
        self.db
            .write(move |tx| -> rusqlite::Result<()> {
                corra_core::threads::modify_thread(tx, thread, |t| t.session_id.take().is_some())?;
                let id = thread.to_string();
                tx.execute("UPDATE threads SET resume_at = NULL WHERE id = ?1", [&id])?;
                let last =
                    tx.query_row("SELECT last_seq FROM threads WHERE id = ?1", [&id], |r| {
                        r.get(0)
                    })?;
                begin_epoch(tx, thread, last, Some(0))
            })
            .await?;
        self.forget_context(thread).await;
        Ok(())
    }

    pub(super) async fn hand_over_again(&self, thread: ThreadId) -> Result<()> {
        self.db
            .write(move |tx| {
                tx.execute(
                    "UPDATE agent_epochs SET handoff_from = 0 WHERE thread = ?1",
                    [thread.to_string()],
                )
            })
            .await
            .map(drop)
    }

    pub(super) async fn handoff(&self, t: &Thread, from: i64) -> Result<Option<String>> {
        let marks = self.db.turn_marks(t.id).await?;
        let starts: Vec<i64> = marks
            .iter()
            .filter(|e| e.seq > from && matches!(e.event, Event::TurnStarted { .. }))
            .map(|e| e.seq)
            .collect();
        let Some(first) = starts.first().copied() else {
            return Ok(None);
        };
        let mut room = HANDOFF_CHARS;
        let mut turns = vec![];
        let mut until = i64::MAX;
        let mut oldest = until;
        for start in starts.iter().rev().copied() {
            let events = self.db.events_between(t.id, start, until).await?;
            until = start;
            let Some(told) = told(&events) else {
                continue;
            };
            let size = told.size();
            if size > room && !turns.is_empty() {
                break;
            }
            turns.push(told.within(room));
            oldest = start;
            room = room.saturating_sub(size);
            if room == 0 {
                break;
            }
        }
        turns.reverse();
        let left_out = starts.iter().filter(|s| **s < oldest).count();
        let mut out = vec![format!(
            "[corra] {} You take over in the same folder, with its files as they are now. This is what was said and done, written down by Corra; the user's next message follows it.",
            if from == 0 {
                "Another agent worked on this thread until now."
            } else {
                "Another agent worked on this thread since your last turn."
            }
        )];
        if left_out > 0 {
            let events = self.db.events_between(t.id, first, first + 1).await?;
            if let Some(told) = told(&events) {
                out.push(format!("## User, at the start\n{}", told.asked));
            }
            out.push(format!(
                "[{left_out} earlier turns are left out. Corra's threads.read tool shows them: thread {}, turn {} and up.]",
                t.id,
                turns.len() + 1
            ));
        }
        out.extend(turns);
        out.push("[corra] End of what happened before. The user's message:".into());
        Ok(Some(out.join("\n\n")))
    }
}

fn last_worked(c: &rusqlite::Connection, thread: ThreadId) -> rusqlite::Result<Option<Worked>> {
    let found: Option<(Option<String>, Option<i64>)> = c
        .query_row(
            "SELECT agent, since FROM unsaid WHERE thread = ?1",
            [thread.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(found.and_then(|(agent, since)| {
        Some(Worked {
            agent: AgentKind::parse(&agent?)?,
            since: since?,
        })
    }))
}

fn leave_unsaid(
    c: &rusqlite::Connection,
    thread: ThreadId,
    worked: Option<Worked>,
    said: &[String],
) -> rusqlite::Result<()> {
    let id = thread.to_string();
    if worked.is_none() && said.is_empty() {
        return c
            .execute("DELETE FROM unsaid WHERE thread = ?1", [id])
            .map(drop);
    }
    c.execute(
        "INSERT OR REPLACE INTO unsaid (thread, agent, since, said) VALUES (?1, ?2, ?3, ?4)",
        params![
            id,
            worked.as_ref().map(|w| w.agent.as_str()),
            worked.as_ref().map(|w| w.since),
            corra_core::json(&said),
        ],
    )
    .map(drop)
}

pub(super) fn begin_epoch(
    c: &rusqlite::Connection,
    thread: ThreadId,
    since: i64,
    handoff_from: Option<i64>,
) -> rusqlite::Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO agent_epochs (thread, since, handoff_from) VALUES (?1, ?2, ?3)",
        params![thread.to_string(), since, handoff_from],
    )
    .map(drop)
}

pub(super) fn handed_over(
    tx: &rusqlite::Transaction,
    thread: ThreadId,
    event: &Event,
) -> rusqlite::Result<()> {
    if let Event::TurnCompleted { outcome, .. } = event
        && *outcome != TurnOutcome::Failed
    {
        tx.execute(
            "UPDATE agent_epochs SET handoff_from = NULL WHERE thread = ?1",
            [thread.to_string()],
        )?;
    }
    Ok(())
}
