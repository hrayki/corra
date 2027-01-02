use std::collections::HashMap;

use corra_proto::*;
use serde_json::Value;

use super::super::session::{Out, Work};
use super::session::keep_end;
use super::stream::{ToolView, tool_view};

struct Open {
    thread: String,
    process: String,
    turn: String,
    parent: Option<String>,
    view: ToolView,
    since: i64,
    left: bool,
}

#[derive(Default)]
pub struct Commands {
    open: HashMap<String, Open>,
}

pub struct Place<'a> {
    pub thread: &'a str,
    pub turn: &'a str,
    pub id: String,
    pub parent: Option<String>,
}

impl Commands {
    pub fn began(&mut self, place: Place, item: &Value) {
        let process = item["processId"].as_str().filter(|p| !p.is_empty());
        let (Some(process), "commandExecution", Some(view)) = (
            process,
            item["type"].as_str().unwrap_or_default(),
            tool_view(item),
        ) else {
            return;
        };
        self.open.insert(
            place.id,
            Open {
                thread: place.thread.to_string(),
                process: process.to_string(),
                turn: place.turn.to_string(),
                parent: place.parent,
                view,
                since: now_ms(),
                left: false,
            },
        );
    }

    pub fn printed(&mut self, id: &str, more: &str) {
        if let Some(c) = self.open.get_mut(id) {
            keep_end(&mut c.view.output, more);
        }
    }

    pub fn runs(&self, id: &str) -> bool {
        self.open.contains_key(id)
    }

    pub fn ended(&mut self, out: &Out, work: &mut Work, id: &str) -> Option<String> {
        let c = self.open.remove(id)?;
        work.end(out, id);
        Some(c.turn)
    }

    pub fn left_behind(&mut self, out: &Out, work: &mut Work, thread: &str) -> bool {
        let mut any = false;
        for (id, c) in &mut self.open {
            if c.thread != thread {
                continue;
            }
            any = true;
            if std::mem::replace(&mut c.left, true) {
                continue;
            }
            work.add(
                out,
                BackgroundWork {
                    id: id.clone(),
                    kind: WorkKind::Command,
                    label: c.view.input["command"].as_str().map(String::from),
                    since: Some(c.since),
                    until: None,
                },
            );
        }
        any
    }

    pub fn only(&mut self, out: &Out, work: &mut Work, thread: &str, running: &[&str]) {
        let gone: Vec<String> = self
            .open
            .iter()
            .filter(|(_, c)| c.left && c.thread == thread && !running.contains(&c.process.as_str()))
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            self.close(out, work, &id);
        }
    }

    pub fn clear(&mut self, out: &Out, work: &mut Work) {
        let all: Vec<String> = self.open.keys().cloned().collect();
        for id in all {
            self.close(out, work, &id);
        }
    }

    pub fn lose_unfinished(&mut self) {
        self.open.retain(|_, c| c.left);
    }

    pub fn process(&self, id: &str) -> Option<(String, String)> {
        let c = self.open.get(id)?;
        Some((c.thread.clone(), c.process.clone()))
    }

    pub fn left_in(&self, thread: &str) -> Vec<String> {
        self.open
            .values()
            .filter(|c| c.thread == thread && c.left)
            .map(|c| c.process.clone())
            .collect()
    }

    fn close(&mut self, out: &Out, work: &mut Work, id: &str) {
        let Some(c) = self.open.remove(id) else {
            return;
        };
        out.completed(
            c.turn,
            Item {
                id: id.to_string(),
                parent: c.parent,
                body: ItemBody::ToolCall {
                    name: c.view.name,
                    input: c.view.input,
                    output: (!c.view.output.is_empty()).then_some(ToolOutput {
                        text: c.view.output,
                        is_error: false,
                        images: vec![],
                        parts: vec![],
                        deferred: None,
                    }),
                    status: ToolStatus::Completed,
                    subagent: None,
                },
            },
        );
        work.end(out, id);
    }
}
