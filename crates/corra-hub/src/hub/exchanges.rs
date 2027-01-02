use anyhow::{Result, bail};
use corra_proto::ThreadId;
use rusqlite::{Connection, OptionalExtension, params};

use super::Hub;

const MOST: i64 = 100;

fn pair(one: ThreadId, other: ThreadId) -> (String, String) {
    let (a, b) = (one.min(other), one.max(other));
    (a.to_string(), b.to_string())
}

pub(super) fn count(c: &Connection, from: ThreadId, to: ThreadId) -> Result<()> {
    let (a, b) = pair(from, to);
    let counted: Option<i64> = c
        .query_row(
            "INSERT INTO exchanges (a, b, sent) VALUES (?1, ?2, 1)
             ON CONFLICT(a, b) DO UPDATE SET sent = sent + 1 WHERE sent < ?3
             RETURNING sent",
            params![a, b, MOST],
            |r| r.get(0),
        )
        .optional()?;
    if counted.is_none() {
        bail!(
            "you and that thread have sent each other {MOST} messages since the user last wrote to either of you, so Corra stops here. Say in your own thread where things stand and what you need, and end your turn; once the user writes to one of you, you can go on"
        );
    }
    Ok(())
}

impl Hub {
    pub async fn user_wrote(&self, thread: ThreadId) -> Result<()> {
        self.db
            .write(move |c| {
                c.execute(
                    "DELETE FROM exchanges WHERE ?1 IN (a, b)",
                    [thread.to_string()],
                )
                .map(drop)
            })
            .await
    }
}
