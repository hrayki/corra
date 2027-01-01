use std::collections::HashMap;
use std::sync::Mutex;

use corra_proto::app::{HubToApp, Step};
use corra_proto::{Event, Item, ItemBody, StoredEvent, ThreadId, ThreadStatus};
use serde_json::{Map, Value};

use super::{Hub, Outbound};

const TEXT: usize = 200;
const LISTED: usize = 8;
const RECALLED: i64 = 40;
const HEAVY: [&str; 5] = ["content", "old_string", "new_string", "edits", "diff"];

struct Latest {
    id: String,
    step: Step,
}

#[derive(Default)]
pub(super) struct Doing(Mutex<HashMap<ThreadId, Latest>>);

impl Doing {
    fn hear(&self, thread: ThreadId, event: &Event) -> Option<HubToApp> {
        let mut all = self.0.lock().unwrap();
        let mut latest = all.remove(&thread);
        let had = latest.is_some();
        let heard = follow(&mut latest, event);
        let step = latest.as_ref().map(|l| l.step.clone());
        if let Some(latest) = latest {
            all.insert(thread, latest);
        }
        (heard && (had || step.is_some())).then_some(HubToApp::Doing { thread, step })
    }

    fn knows(&self, thread: ThreadId) -> bool {
        self.0.lock().unwrap().contains_key(&thread)
    }

    fn recall(&self, thread: ThreadId, events: &[StoredEvent]) {
        let mut latest = None;
        for e in events {
            follow(&mut latest, &e.event);
        }
        if let Some(latest) = latest {
            self.0.lock().unwrap().entry(thread).or_insert(latest);
        }
    }

    fn drop(&self, thread: ThreadId) -> Option<HubToApp> {
        let had = self.0.lock().unwrap().remove(&thread);
        had.map(|_| HubToApp::Doing { thread, step: None })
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
                        tracing::warn!(thread = %t.id, "couldn't read a thread's latest step: {e:#}");
                    }
                }
            }
        }
        let all = self.doing.0.lock().unwrap();
        all.iter()
            .map(|(t, l)| HubToApp::Doing {
                thread: *t,
                step: Some(l.step.clone()),
            })
            .collect()
    }
}

fn follow(latest: &mut Option<Latest>, event: &Event) -> bool {
    match event {
        Event::ItemStarted { item, .. } => {
            let started = latest_of(item);
            let heard = started.is_some();
            *latest = started.or(latest.take());
            heard
        }
        Event::ItemCompleted { item, .. } => {
            let newer = latest.as_ref().is_some_and(|l| l.id != item.id);
            let Some(ended) = latest_of(item).filter(|_| !newer) else {
                return false;
            };
            *latest = Some(ended);
            true
        }
        Event::TurnStarted { .. } | Event::TurnCompleted { .. } => {
            *latest = None;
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

fn latest_of(item: &Item) -> Option<Latest> {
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
    let mut shown = brief(input);
    let cut = input["changes"]
        .as_array()
        .is_some_and(|c| c.len() > LISTED);
    if let (true, Value::Object(o)) = (cut, &mut shown)
        && let Some(changed) = corra_core::window::changed(input)
    {
        o.insert("changed".into(), changed);
    }
    Some(Latest {
        id: item.id.clone(),
        step: Step {
            name: name.clone(),
            input: shown,
            status: *status,
        },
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
