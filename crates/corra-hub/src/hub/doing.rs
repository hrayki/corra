use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use corra_proto::app::{HubToApp, Step};
use corra_proto::{Event, Item, ItemBody, StoredEvent, ThreadId, ThreadStatus, ToolStatus};
use serde_json::{Map, Value};

use super::{Hub, Outbound};

const KEPT: usize = 5;
const TEXT: usize = 200;
const LISTED: usize = 8;
const RECALLED: i64 = 40;
const HEAVY: [&str; 5] = ["content", "old_string", "new_string", "edits", "diff"];

#[derive(Default)]
pub(super) struct Doing(Mutex<HashMap<ThreadId, VecDeque<Step>>>);

impl Doing {
    fn message(thread: ThreadId, steps: &VecDeque<Step>) -> HubToApp {
        HubToApp::Doing {
            thread,
            steps: steps.iter().cloned().collect(),
        }
    }

    fn hear(&self, thread: ThreadId, event: &Event) -> Option<HubToApp> {
        let mut all = self.0.lock().unwrap();
        let steps = all.entry(thread).or_default();
        let had = !steps.is_empty();
        let heard = follow(steps, event);
        let said = (heard && (had || !steps.is_empty())).then(|| Self::message(thread, steps));
        if steps.is_empty() {
            all.remove(&thread);
        }
        said
    }

    fn knows(&self, thread: ThreadId) -> bool {
        self.0.lock().unwrap().contains_key(&thread)
    }

    fn recall(&self, thread: ThreadId, events: &[StoredEvent]) {
        let mut steps = VecDeque::new();
        for e in events {
            follow(&mut steps, &e.event);
        }
        if !steps.is_empty() {
            self.0.lock().unwrap().entry(thread).or_insert(steps);
        }
    }

    fn drop(&self, thread: ThreadId) -> Option<HubToApp> {
        self.0
            .lock()
            .unwrap()
            .remove(&thread)
            .map(|_| Self::message(thread, &VecDeque::new()))
    }
}

impl Hub {
    pub(super) fn doing(&self, thread: ThreadId, event: &Event) {
        if let Some(m) = self.doing.hear(thread, event) {
            self.publish(Outbound::All(m));
        }
    }

    pub(super) fn doing_nothing(&self, thread: ThreadId) {
        if let Some(m) = self.doing.drop(thread) {
            self.publish(Outbound::All(m));
        }
    }

    pub async fn doing_messages(&self) -> Vec<HubToApp> {
        for t in self.db.threads().await.unwrap_or_default() {
            if matches!(t.status, ThreadStatus::Running | ThreadStatus::Waiting)
                && !self.doing.knows(t.id)
            {
                match self.db.events_tail(t.id, RECALLED).await {
                    Ok(events) => self.doing.recall(t.id, &events),
                    Err(e) => {
                        tracing::warn!(thread = %t.id, "couldn't read a thread's last steps: {e:#}");
                    }
                }
            }
        }
        let all = self.doing.0.lock().unwrap();
        all.iter().map(|(t, s)| Doing::message(*t, s)).collect()
    }
}

fn follow(steps: &mut VecDeque<Step>, event: &Event) -> bool {
    match event {
        Event::ItemStarted { item, .. } | Event::ItemCompleted { item, .. } => {
            let Some(step) = step_of(item) else {
                return false;
            };
            if let Some(known) = steps.iter_mut().find(|s| s.id == step.id) {
                *known = step;
            } else {
                steps.push_back(step);
                if steps.len() > KEPT {
                    steps.pop_front();
                }
            }
            true
        }
        Event::TurnStarted { .. } | Event::TurnCompleted { .. } => {
            steps.clear();
            true
        }
        Event::Session { .. }
        | Event::Request { .. }
        | Event::RequestResolved { .. }
        | Event::SettingsChanged { .. }
        | Event::Checkpoint { .. }
        | Event::Status { .. }
        | Event::Compacted { .. }
        | Event::Notice { .. }
        | Event::Unread { .. } => false,
    }
}

fn step_of(item: &Item) -> Option<Step> {
    let ItemBody::ToolCall {
        name,
        input,
        status,
        ..
    } = &item.body
    else {
        return None;
    };
    if item.parent.is_some() {
        return None;
    }
    let worked = !matches!(status, ToolStatus::Failed | ToolStatus::Denied);
    let (added, removed) = lines_changed(input).filter(|_| worked).unzip();
    Some(Step {
        id: item.id.clone(),
        name: name.clone(),
        input: brief(input),
        status: *status,
        added,
        removed,
    })
}

fn brief(v: &Value) -> Value {
    match v {
        Value::String(s) => match s.char_indices().nth(TEXT) {
            Some((end, _)) => Value::String(s[..end].to_string()),
            None => v.clone(),
        },
        Value::Array(list) => Value::Array(list.iter().take(LISTED).map(brief).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .filter(|(k, _)| !HEAVY.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), brief(v)))
                .collect::<Map<_, _>>(),
        ),
        Value::Null | Value::Bool(_) | Value::Number(_) => v.clone(),
    }
}

fn lines_changed(input: &Value) -> Option<(u32, u32)> {
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    let replaced = |v: &Value| {
        let (old, new) = (text(v, "old_string"), text(v, "new_string"));
        (old.is_some() || new.is_some())
            .then(|| between(&old.unwrap_or_default(), &new.unwrap_or_default()))
    };
    if let Some(changes) = input.get("changes").and_then(Value::as_array) {
        return sum(changes.iter().filter_map(|c| {
            let diff = text(c, "diff")?;
            let kind = c.pointer("/kind/type").and_then(Value::as_str);
            Some(patched(&diff, kind))
        }));
    }
    if let Some(edits) = input.get("edits").and_then(Value::as_array) {
        return sum(edits.iter().filter_map(replaced));
    }
    replaced(input).or_else(|| text(input, "content").map(|c| (count(c.lines().count()), 0)))
}

fn sum(parts: impl Iterator<Item = (u32, u32)>) -> Option<(u32, u32)> {
    parts.reduce(|a, b| (a.0 + b.0, a.1 + b.1))
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn between(old: &str, new: &str) -> (u32, u32) {
    let (old, new): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    let same = |a: &mut dyn Iterator<Item = (&&str, &&str)>| a.take_while(|(x, y)| x == y).count();
    let start = same(&mut old.iter().zip(&new));
    let end = same(&mut old[start..].iter().rev().zip(new[start..].iter().rev()));
    (
        count(new.len() - start - end),
        count(old.len() - start - end),
    )
}

fn patched(diff: &str, kind: Option<&str>) -> (u32, u32) {
    if diff.lines().any(|l| l.starts_with("@@")) {
        let of = |sign: char, file: &str| {
            count(
                diff.lines()
                    .filter(|l| l.starts_with(sign) && !l.starts_with(file))
                    .count(),
            )
        };
        return (of('+', "+++ "), of('-', "--- "));
    }
    let all = count(diff.lines().count());
    match kind {
        Some("add") => (all, 0),
        Some("delete") => (0, all),
        Some(_) | None => (0, 0),
    }
}
