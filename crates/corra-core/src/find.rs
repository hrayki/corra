use std::collections::{HashMap, HashSet};

use corra_proto::app::{FindHit, Found};
use corra_proto::{Event, InputPart, ItemBody, StoredEvent};

const LIMIT: u32 = 1000;
const NOTE: &str = "[corra] ";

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
                if input.len() == 1
                    && let Some(note) = text.strip_prefix(NOTE)
                {
                    text = note.to_string();
                }
                if !input.is_empty() {
                    self.asked.insert(turn.clone());
                }
                self.starts.insert(turn.clone(), e.seq);
                self.shown.push(Shown {
                    turn,
                    start: e.seq,
                    seq: e.seq,
                    text,
                    gone: false,
                });
            }
            Event::ItemCompleted { turn, item } if item.parent.is_none() => {
                let text = match item.body {
                    ItemBody::UserMessage { content } => typed(&content),
                    ItemBody::AgentMessage { text } => text,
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
}
