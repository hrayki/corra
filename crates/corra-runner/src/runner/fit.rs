use corra_proto::runner::{MAX_MESSAGE, RunnerMsg};
use corra_proto::{Event, NoticeLevel, ThreadId};
use serde_json::Value;

const ROOM: usize = MAX_MESSAGE - (64 << 10);

fn mebibytes(n: usize) -> String {
    format!("{:.1} MiB", n as f64 / f64::from(1 << 20))
}

fn left_out(n: usize) -> String {
    format!(
        "[Corra left out {} here: a message to the hub carries at most {} MiB]",
        mebibytes(n),
        MAX_MESSAGE >> 20
    )
}

fn largest(v: &Value, at: &mut Vec<Step>, best: &mut Option<(usize, Vec<Step>)>) {
    match v {
        Value::String(s) if best.as_ref().is_none_or(|(n, _)| s.len() > *n) => {
            *best = Some((s.len(), at.clone()));
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                at.push(Step::Index(i));
                largest(item, at, best);
                at.pop();
            }
        }
        Value::Object(fields) => {
            for (k, item) in fields {
                at.push(Step::Key(k.clone()));
                largest(item, at, best);
                at.pop();
            }
        }
        Value::String(_) | Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

#[derive(Clone)]
enum Step {
    Index(usize),
    Key(String),
}

fn at_path<'a>(v: &'a mut Value, path: &[Step]) -> Option<&'a mut Value> {
    path.iter().try_fold(v, |v, step| match step {
        Step::Index(i) => v.get_mut(*i),
        Step::Key(k) => v.get_mut(k.as_str()),
    })
}

fn shrink(mut v: Value, mut size: usize) -> Option<Value> {
    while size > ROOM {
        let mut best = None;
        largest(&v, &mut vec![], &mut best);
        let (n, path) = best?;
        let notice = left_out(n);
        if n <= notice.len() {
            return None;
        }
        size = (size + notice.len()).saturating_sub(n);
        *at_path(&mut v, &path)? = Value::String(notice);
    }
    Some(v)
}

pub(super) fn fit_event(thread: ThreadId, event: Event) -> Event {
    let size = serde_json::to_vec(&event).map_or(0, |v| v.len());
    if size <= ROOM {
        return event;
    }
    tracing::warn!(
        %thread,
        "an event was {}, over what a message to the hub carries; its largest parts were left out",
        mebibytes(size)
    );
    serde_json::to_value(&event)
        .ok()
        .and_then(|v| shrink(v, size))
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_else(|| Event::Notice {
            level: NoticeLevel::Warning,
            text: left_out(size),
        })
}

pub(super) fn fitting(msg: RunnerMsg) -> Option<String> {
    let msg = if let RunnerMsg::Event {
        thread,
        seq,
        ts,
        event,
    } = msg
    {
        RunnerMsg::Event {
            thread,
            seq,
            ts,
            event: fit_event(thread, event),
        }
    } else {
        msg
    };
    let text = serde_json::to_string(&msg).ok()?;
    if text.len() <= MAX_MESSAGE {
        return Some(text);
    }
    let size = mebibytes(text.len());
    let RunnerMsg::Reply { id, .. } = msg else {
        tracing::warn!("dropped a {size} message to the hub, over what a message carries");
        return None;
    };
    tracing::warn!("an answer to the hub was {size}, over what a message carries");
    serde_json::to_string(&RunnerMsg::Reply {
        id,
        ok: None,
        err: Some(format!(
            "the answer was {size}, over the {} MiB a message to the hub carries",
            MAX_MESSAGE >> 20
        )),
    })
    .ok()
}
