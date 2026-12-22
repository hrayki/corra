use std::collections::{HashMap, HashSet};

use corra_proto::app::{FindHit, Found, Said};
use corra_proto::{Event, InputPart, ItemBody, StoredEvent, ThreadId};

use crate::events::EventSource;

const LIMIT: u32 = 1000;
const CHUNK: i64 = 2000;
const NOTE: &str = "[corra] ";
const COMPACT: &str = "/compact";
const SAID: usize = 200;

pub fn fold(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).collect()
}

fn typed(input: &[InputPart]) -> String {
    input
        .iter()
        .filter_map(|p| {
            if let InputPart::Text { text } = p {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect()
}

pub fn turn_of(e: &Event) -> Option<&str> {
    if let Event::TurnStarted { turn, .. }
    | Event::ItemStarted { turn, .. }
    | Event::ItemCompleted { turn, .. }
    | Event::Request { turn, .. }
    | Event::TurnCompleted { turn, .. }
    | Event::Checkpoint { turn, .. } = e
    {
        Some(turn)
    } else {
        None
    }
}

struct Shown {
    turn: String,
    start: i64,
    seq: i64,
    at: i64,
    said: Option<String>,
    text: String,
    gone: bool,
}

#[derive(Default)]
pub struct Messages {
    shown: Vec<Shown>,
    items: HashMap<String, Vec<usize>>,
    asked: HashSet<String>,
    starts: HashMap<String, i64>,
}

impl Messages {
    pub fn add(&mut self, e: StoredEvent) {
        match e.event {
            Event::TurnStarted { turn, input, .. } => {
                let mut text = typed(&input);
                let mut said = Some(format!("{turn}:input"));
                if input.len() == 1
                    && let Some(note) = text.strip_prefix(NOTE)
                {
                    text = note.to_string();
                    said = None;
                }
                if !input.is_empty() {
                    self.asked.insert(turn.clone());
                }
                self.starts.insert(turn.clone(), e.seq);
                self.shown.push(Shown {
                    turn,
                    start: e.seq,
                    seq: e.seq,
                    at: e.ts,
                    said,
                    text,
                    gone: false,
                });
            }
            Event::ItemCompleted { turn, item } if item.parent.is_none() => {
                let (text, said) = match item.body {
                    ItemBody::UserMessage { content } => {
                        let text = typed(&content);
                        let said = (!text.starts_with(NOTE)).then(|| item.id.clone());
                        (text, said)
                    }
                    ItemBody::AgentMessage { text } => (text, None),
                    ItemBody::Reasoning { .. }
                    | ItemBody::ToolCall { .. }
                    | ItemBody::Todos { .. }
                    | ItemBody::TaskResult { .. }
                    | ItemBody::AgentInfo { .. }
                    | ItemBody::Compaction { .. }
                    | ItemBody::Download { .. } => return,
                };
                let shown = &mut self.shown;
                let same = self.items.entry(item.id.clone()).or_default();
                if item.id == format!("{turn}:input") {
                    for &i in same.iter() {
                        if shown[i].turn != turn {
                            shown[i].gone = true;
                        }
                    }
                    if self.asked.contains(&turn) {
                        return;
                    }
                }
                match same
                    .iter()
                    .find(|&&i| shown[i].turn == turn && !shown[i].gone)
                {
                    Some(&i) => shown[i].text = text,
                    None => {
                        same.push(shown.len());
                        shown.push(Shown {
                            start: self.starts.get(&turn).copied().unwrap_or(e.seq),
                            turn,
                            seq: e.seq,
                            at: e.ts,
                            said,
                            text,
                            gone: false,
                        });
                    }
                }
            }
            Event::Session { .. }
            | Event::ItemStarted { .. }
            | Event::ItemCompleted { .. }
            | Event::Request { .. }
            | Event::RequestResolved { .. }
            | Event::TurnCompleted { .. }
            | Event::SettingsChanged { .. }
            | Event::Checkpoint { .. }
            | Event::Status { .. }
            | Event::Compacted { .. }
            | Event::Notice { .. }
            | Event::Unread { .. } => {}
        }
    }

    pub fn found(mut self, needle: &str) -> Found {
        self.shown.sort_by_key(|s| (s.start, s.seq));
        let mut found = Found::default();
        let mut total = 0;
        for s in self.shown.iter().rev().filter(|s| !s.gone) {
            let n = fold(&s.text).matches(needle).count() as u32;
            if n == 0 {
                continue;
            }
            if total >= LIMIT {
                found.capped = true;
                break;
            }
            total += n;
            found.hits.push(FindHit { seq: s.seq, n });
        }
        found.hits.reverse();
        found
    }

    pub fn said(mut self) -> Vec<Said> {
        self.shown.sort_by_key(|s| (s.start, s.seq));
        self.shown
            .into_iter()
            .filter(|s| !s.gone)
            .filter_map(|s| {
                let item = s.said?;
                let text = s.text.split_whitespace().collect::<Vec<_>>().join(" ");
                if text.is_empty() || text == COMPACT {
                    return None;
                }
                Some(Said {
                    seq: s.seq,
                    item,
                    text: text.chars().take(SAID).collect(),
                    at: s.at,
                })
            })
            .collect()
    }
}

fn messages<S: EventSource>(source: &S, thread: ThreadId) -> rusqlite::Result<Messages> {
    let last = source.thread_last_seq(thread)?;
    let mut messages = Messages::default();
    let mut after = 0;
    while after < last {
        for e in source.messages_between(thread, after, after + CHUNK)? {
            messages.add(e);
        }
        after += CHUNK;
    }
    Ok(messages)
}

pub fn find<S: EventSource>(source: &S, thread: ThreadId, query: &str) -> rusqlite::Result<Found> {
    let needle = fold(query);
    if needle.is_empty() {
        return Ok(Found::default());
    }
    Ok(messages(source, thread)?.found(&needle))
}

pub fn said<S: EventSource>(source: &S, thread: ThreadId) -> rusqlite::Result<Vec<Said>> {
    Ok(messages(source, thread)?.said())
}

pub fn turns_down_to<S: EventSource>(
    source: &S,
    thread: ThreadId,
    before: i64,
    to: i64,
) -> rusqlite::Result<i64> {
    let held = source.event_at(thread, to)?;
    let start = match held.as_ref().and_then(|e| turn_of(&e.event)) {
        Some(turn) => source.turn_start(thread, turn, to)?,
        None => None,
    };
    let start = match start {
        Some(s) => s,
        None => source
            .turn_starts_before(thread, to + 1, 1)?
            .first()
            .copied()
            .unwrap_or(0),
    };
    source.turns_between(thread, start, before)
}
