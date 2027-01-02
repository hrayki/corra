use rusqlite::{Transaction, params};
use serde_json::{Value, json};

struct Card {
    thread: String,
    seq: i64,
    id: String,
    asked: Value,
}

fn names(asked: &Value) -> String {
    let things = asked["things"].as_array().into_iter().flatten();
    let names: Vec<&str> = things
        .filter_map(|t| t["label"].as_str().or_else(|| t["name"].as_str()))
        .collect();
    if names.is_empty() {
        "something".into()
    } else {
        names.join(" and ")
    }
}

fn say(tx: &Transaction, thread: &str, seq: i64, text: &str) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE events SET kind = 'notice', packed = ?3 WHERE thread = ?1 AND seq = ?2",
        params![
            thread,
            seq,
            json!({ "kind": "notice", "level": "info", "text": text }).to_string()
        ],
    )
    .map(drop)
}

pub fn access_cards_become_notices(tx: &Transaction) -> rusqlite::Result<()> {
    let cards: Vec<Card> = tx
        .prepare(
            "SELECT e.thread, e.seq, e.data ->> '$.id', e.data ->> '$.request.input'
               FROM threads t CROSS JOIN events e INDEXED BY events_by_kind
                 ON e.thread = t.id AND e.kind = 'request'
              WHERE json_valid(e.data) AND e.data ->> '$.request.action' = 'access.request'",
        )?
        .query_map([], |r| {
            let asked: Option<String> = r.get(3)?;
            Ok(Card {
                thread: r.get(0)?,
                seq: r.get(1)?,
                id: r.get(2)?,
                asked: asked
                    .and_then(|a| serde_json::from_str(&a).ok())
                    .unwrap_or_default(),
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    for c in cards {
        let names = names(&c.asked);
        let why = c.asked["why"].as_str().unwrap_or_default();
        say(
            tx,
            &c.thread,
            c.seq,
            &format!("The agent asked for access to {names}: {why}"),
        )?;
        let answers: Vec<(i64, Option<String>)> = tx
            .prepare_cached(
                "SELECT seq, data ->> '$.response.type' FROM events INDEXED BY events_by_kind
                  WHERE thread = ?1 AND kind = 'request_resolved' AND json_valid(data) AND data ->> '$.id' = ?2",
            )?
            .query_map([&c.thread, &c.id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (seq, answer) in answers {
            let text = match answer.as_deref() {
                Some("allow") => format!("You allowed {names}."),
                Some("deny") => format!("You said no to {names}."),
                _ => format!("The access to {names} ended."),
            };
            say(tx, &c.thread, seq, &text)?;
        }
    }
    Ok(())
}
