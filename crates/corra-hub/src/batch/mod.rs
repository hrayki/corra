pub mod wake;

use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, params};

use corra_core::{opt_uuid, uuid};
use wake::{Change, Member, Outcome, Step, WakeUp};

const BRIEF_CHARS: usize = 600;

#[derive(Debug, Clone, PartialEq)]
pub struct Ended {
    pub thread: ThreadId,
    pub outcome: Option<Outcome>,
    pub error: Option<String>,
    pub summary: Option<String>,
}

pub struct Stepped {
    pub step: Step,
    pub waiter: ThreadId,
    pub batch: Vec<Ended>,
}

pub fn new_batch() -> String {
    let id = new_id().simple().to_string();
    id[id.len() - 8..].to_string()
}

pub fn join(
    c: &Connection,
    waiter: ThreadId,
    batch: &str,
    thread: ThreadId,
) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO waits(thread, waiter, batch) VALUES (?1, ?2, ?3)
         ON CONFLICT(thread) DO UPDATE SET waiter = excluded.waiter, batch = excluded.batch, outcome = NULL, error = NULL, summary = NULL",
        params![thread.to_string(), waiter.to_string(), batch],
    )
    .map(|_| ())
}

pub fn leave(c: &Connection, thread: ThreadId, waiter: ThreadId) -> rusqlite::Result<bool> {
    c.execute(
        "DELETE FROM waits WHERE thread = ?1 AND waiter = ?2",
        params![thread.to_string(), waiter.to_string()],
    )
    .map(|n| n > 0)
}

pub fn waiter(c: &Connection, thread: ThreadId) -> rusqlite::Result<Option<ThreadId>> {
    c.query_row(
        "SELECT waiter FROM waits WHERE thread = ?1",
        [thread.to_string()],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .map(opt_uuid)
}

fn ended_in(c: &Connection, batch: &str) -> rusqlite::Result<Vec<Ended>> {
    c.prepare("SELECT thread, outcome, error, summary FROM waits WHERE batch = ?1 ORDER BY rowid")?
        .query_map([batch], |r| {
            Ok(Ended {
                thread: uuid(r.get(0)?),
                outcome: r
                    .get::<_, Option<String>>(1)?
                    .and_then(|s| Outcome::parse(&s)),
                error: r.get(2)?,
                summary: r.get(3)?,
            })
        })?
        .collect()
}

pub fn step_in(
    c: &Connection,
    thread: ThreadId,
    change: Change,
    error: Option<&str>,
    summary: Option<&str>,
) -> rusqlite::Result<Option<Stepped>> {
    let id = thread.to_string();
    let Some((batch, waiter, before)) = c
        .query_row(
            "SELECT batch, waiter, outcome FROM waits WHERE thread = ?1",
            [&id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(None);
    };
    let members: Vec<Member> = ended_in(c, &batch)?
        .into_iter()
        .map(|e| Member {
            thread: e.thread,
            outcome: e.outcome,
        })
        .collect();
    let Some(step) = wake::step(&members, thread, change) else {
        return Ok(None);
    };
    c.execute(
        "UPDATE waits SET outcome = ?2 WHERE thread = ?1",
        params![id, step.outcome.map(|o| o.as_str())],
    )?;
    if before.is_none() && step.outcome.is_some() {
        c.execute(
            "UPDATE waits SET error = ?2, summary = COALESCE(?3, summary) WHERE thread = ?1",
            params![id, error, summary],
        )?;
    }
    if step.own_batch {
        c.execute(
            "UPDATE waits SET batch = ?2 WHERE thread = ?1",
            params![id, new_batch()],
        )?;
    }
    Ok(Some(Stepped {
        step,
        waiter: uuid(waiter),
        batch: ended_in(c, &batch)?,
    }))
}

fn brief(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= BRIEF_CHARS {
        return flat;
    }
    let mut s: String = flat.chars().take(BRIEF_CHARS).collect();
    s.push_str("… [cut]");
    s
}

fn ended(outcome: Option<Outcome>, error: Option<&str>) -> String {
    match (outcome, error) {
        (Some(Outcome::Done), _) => "finished its turn".into(),
        (Some(Outcome::Stopped), _) => "was stopped mid-turn".into(),
        (Some(Outcome::Failed), Some(e)) => format!("stopped with an error: {e}"),
        (Some(Outcome::Failed), None) => "stopped with an error".into(),
        (Some(Outcome::Deleted), _) => "was deleted".into(),
        (Some(Outcome::Away), _) => "was moved out of your reach".into(),
        (None, _) => "is still working".into(),
    }
}

pub struct Named {
    pub title: String,
    pub project: String,
    pub same_project: bool,
}

pub fn message(
    wake: WakeUp,
    thread: ThreadId,
    batch: &[Ended],
    name: impl Fn(ThreadId) -> Named,
) -> Option<String> {
    let me = batch.iter().find(|e| e.thread == thread)?;
    let line = |e: &Ended| {
        let n = name(e.thread);
        format!("The thread \"{}\" in {} ({})", n.title, n.project, e.thread)
    };
    fn said(e: &Ended, same_project: bool) -> Option<&str> {
        e.summary
            .as_deref()
            .filter(|s| same_project && !s.trim().is_empty())
    }
    let text = match wake {
        WakeUp::Finished => {
            let mut text = format!(
                "[corra] {} {}.",
                line(me),
                ended(me.outcome, me.error.as_deref())
            );
            if let Some(last) = said(me, name(me.thread).same_project) {
                text.push_str("\n\nIts last message:\n\n");
                text.push_str(&crate::follow::clip(
                    last,
                    crate::follow::LAST_MESSAGE_CHARS,
                ));
            }
            text
        }
        WakeUp::FailedEarly => format!(
            "[corra] {} {}. Others you started with it are still working; you'll hear once when they have all ended.",
            line(me),
            ended(me.outcome, me.error.as_deref())
        ),
        WakeUp::AllDone => {
            let mut text = format!(
                "[corra] All {} threads you started together have ended:\n",
                batch.len()
            );
            for e in batch {
                text.push_str(&format!(
                    "\n- {} {}.",
                    line(e),
                    ended(e.outcome, e.error.as_deref())
                ));
                if let Some(s) = said(e, name(e.thread).same_project) {
                    text.push_str(&format!(" Its last message: {}", brief(s)));
                }
            }
            text.push_str("\n\nthreads.read with final: true returns a thread's whole last message; with page: 1, its last steps.");
            text
        }
    };
    Some(text)
}

pub fn change_of(event: &Event) -> Option<Change> {
    if let Event::TurnCompleted { outcome, .. } = event {
        return Some(Change::Finished(match outcome {
            TurnOutcome::Completed => Outcome::Done,
            TurnOutcome::Interrupted => Outcome::Stopped,
            TurnOutcome::Failed => Outcome::Failed,
        }));
    }
    matches!(event, Event::TurnStarted { .. }).then_some(Change::Started)
}
