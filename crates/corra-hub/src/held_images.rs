use corra_proto::*;
use rusqlite::{Connection, OptionalExtension, params};

pub(crate) fn hold_images(
    tx: &rusqlite::Transaction,
    thread: ThreadId,
    agent: AgentKind,
    event: &Event,
) -> rusqlite::Result<()> {
    let limits = HarnessInfo::of(agent).images.limits;
    let mut held = held_images_of(tx, thread)?;
    let was = held;
    event.hold_images(&mut held, &limits);
    if held == was {
        return Ok(());
    }
    save_held_images(tx, thread, held)
}

fn save_held_images(
    tx: &rusqlite::Transaction,
    thread: ThreadId,
    held: images::HeldImages,
) -> rusqlite::Result<()> {
    let (all, newest) = (held.all, held.newest);
    tx.execute(
        "INSERT INTO held_images (thread, count, bytes, tokens, newest_count, newest_bytes, newest_tokens)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (thread) DO UPDATE SET count = ?2, bytes = ?3, tokens = ?4,
         newest_count = ?5, newest_bytes = ?6, newest_tokens = ?7",
        params![
            thread.to_string(),
            all.count,
            all.bytes as i64,
            all.tokens as i64,
            newest.count,
            newest.bytes as i64,
            newest.tokens as i64
        ],
    )?;
    Ok(())
}

pub(crate) fn count_held_images(
    c: &Connection,
    thread: ThreadId,
    (mut held, mut last, mut was): (images::HeldImages, i64, String),
) -> rusqlite::Result<Option<(images::HeldImages, i64, String)>> {
    let Some(agent) = c
        .query_row(
            "SELECT agent FROM threads WHERE id = ?1",
            [thread.to_string()],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let Some(kind) = AgentKind::parse(&agent) else {
        tracing::warn!(%thread, agent, "skipping held images for an unknown agent");
        return Ok(None);
    };
    let limits = HarnessInfo::of(kind).images.limits;
    let mut stmt = c.prepare(
        "SELECT seq, data FROM events WHERE thread = ?1 AND seq > ?2 AND kind = 'item_completed'
         AND (data LIKE '%\"stored_image\"%' OR data LIKE '%\"type\":\"compaction\"%'
              OR data LIKE '%\"type\":\"user_message\"%') ORDER BY seq",
    )?;
    let mut rows = stmt.query(params![thread.to_string(), last])?;
    while let Some(row) = rows.next()? {
        (last, was) = (row.get(0)?, row.get(1)?);
        if let Ok(event) = serde_json::from_str::<Event>(&was) {
            event.hold_images(&mut held, &limits);
        }
    }
    Ok(Some((held, last, was)))
}

pub(crate) fn recount_held_images(
    tx: &rusqlite::Transaction,
    thread: ThreadId,
    read: (images::HeldImages, i64, String),
) -> rusqlite::Result<()> {
    let unchanged = tx
        .query_row(
            "SELECT data = ?3 FROM events WHERE thread = ?1 AND seq = ?2",
            params![thread.to_string(), read.1, read.2],
            |r| r.get(0),
        )
        .optional()?;
    let read = match unchanged {
        Some(true) => read,
        _ => Default::default(),
    };
    match count_held_images(tx, thread, read)? {
        Some((held, ..)) => save_held_images(tx, thread, held),
        None => Ok(()),
    }
}

pub(crate) fn held_images_of(
    c: &Connection,
    thread: ThreadId,
) -> rusqlite::Result<images::HeldImages> {
    let tally = |r: &rusqlite::Row, at: usize| -> rusqlite::Result<images::ImageTally> {
        Ok(images::ImageTally {
            count: r.get(at)?,
            bytes: r.get::<_, i64>(at + 1)? as u64,
            tokens: r.get::<_, i64>(at + 2)? as u64,
        })
    };
    Ok(c.query_row(
        "SELECT count, bytes, tokens, newest_count, newest_bytes, newest_tokens FROM held_images WHERE thread = ?1",
        [thread.to_string()],
        |r| {
            Ok(images::HeldImages {
                all: tally(r, 0)?,
                newest: tally(r, 3)?,
            })
        },
    )
    .optional()?
    .unwrap_or_default())
}
