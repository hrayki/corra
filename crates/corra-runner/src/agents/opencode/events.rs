use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use corra_core::notes::NOTE;
use corra_proto::*;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::lists::model_id;
use super::native::{
    NAME, State, announce, cancel_job, failure, quietly, relist_soon, resets_at, session_path,
};
use super::server::{Refused, part};
use super::{asks, past, tools};
use crate::agents::SessionCtx;
use crate::agents::acp::{SCRIPT, retry_news};
use crate::agents::pictures;
use crate::agents::session::{AboutAgent, Out, add_usage};

const MOST_CALLS: usize = 50;
const MOST_OVER: usize = 500;
const CATCHES_UP_IN: u32 = 50;
const SENT_STARTS_IN: Duration = Duration::from_secs(5);

pub(super) struct Place<'a> {
    pub(super) out: &'a Out,
    pub(super) folder: &'a Path,
    pub(super) turn: String,
}

#[derive(Default)]
pub(super) struct Scope {
    parent: Option<String>,
    prefix: Option<String>,
    said: HashMap<Key, Slot>,
    over: HashSet<Key>,
    ended: HashSet<String>,
    left: HashSet<String>,
    held: Vec<(String, tools::Tool)>,
    pub(super) tools: HashMap<String, tools::Tool>,
    n: u64,
    last: String,
    steps: u64,
}

type Key = (bool, String, u64);

struct Slot {
    id: String,
    text: String,
}

#[derive(Default)]
pub(super) struct Kid {
    pub(super) anchor: Option<String>,
    pub(super) turn: String,
    pub(super) running: bool,
    pub(super) stopped: bool,
    sub: Subagent,
    owned: bool,
    began: i64,
    used: Option<u64>,
    pub(super) scope: Scope,
}

pub(super) struct Shell {
    session: String,
    call: Option<String>,
    command: String,
    pub(super) work: Option<String>,
    row: Option<(tools::Tool, Option<String>)>,
}

pub(super) struct Compacting {
    id: String,
    turn: String,
    began: Instant,
    trigger: &'static str,
    before: Option<u64>,
    took: Option<u64>,
}

impl Kid {
    pub(super) fn from_session(s: &Value) -> Kid {
        let text = |k: &str| s[k].as_str().filter(|t| !t.is_empty()).map(String::from);
        Kid {
            sub: Subagent {
                description: text("title").unwrap_or_else(|| "Subagent".into()),
                kind: text("agent"),
                background: true,
                ..Subagent::default()
            },
            ..Kid::default()
        }
    }
}

fn text_item(thought: bool, text: String) -> ItemBody {
    if thought {
        ItemBody::Reasoning { text }
    } else {
        ItemBody::AgentMessage { text }
    }
}

impl Scope {
    pub(super) fn step(&mut self, at: &Place, kind: &str, data: &Value) {
        match kind {
            "session.text.delta" => self.delta(at, false, data),
            "session.reasoning.delta" => self.delta(at, true, data),
            "session.text.ended" => self.text_ended(at, false, data),
            "session.reasoning.ended" => self.text_ended(at, true, data),
            "session.tool.input.started" => self.tool_begins(at, data),
            "session.tool.input.delta" => self.tool_input(at, data),
            "session.tool.called" => self.tool_called(at, data),
            "session.tool.success" => self.tool_ended(at, data, false),
            "session.tool.failed" => self.tool_ended(at, data, true),
            _ => {}
        }
    }

    fn item(&self, id: String, body: ItemBody) -> Item {
        Item {
            id,
            parent: self.parent.clone(),
            body,
        }
    }

    fn slot(&mut self, at: &Place, key: Key) -> &mut Slot {
        let (n, prefix) = (&mut self.n, self.prefix.as_ref().unwrap_or(&at.turn));
        self.said.entry(key).or_insert_with_key(|(thought, _, _)| {
            *n += 1;
            let mark = if *thought { "r" } else { "m" };
            Slot {
                id: format!("{prefix}:{mark}{n}"),
                text: String::new(),
            }
        })
    }

    fn delta(&mut self, at: &Place, thought: bool, data: &Value) {
        let more = data["delta"].as_str().unwrap_or_default();
        let over = self.over.contains(&key(thought, data));
        if more.is_empty() || over {
            return;
        }
        let parent = self.parent.clone();
        let slot = self.slot(at, key(thought, data));
        slot.text.push_str(more);
        let text = more.to_string();
        let delta = if thought {
            Delta::Reasoning { text }
        } else {
            Delta::Text { text }
        };
        at.out
            .delta(at.turn.clone(), slot.id.clone(), parent, delta);
    }

    fn text_ended(&mut self, at: &Place, thought: bool, data: &Value) {
        let text = data["text"].as_str().unwrap_or_default().to_string();
        if !self.over.insert(key(thought, data)) {
            return;
        }
        if text.is_empty() {
            self.said.remove(&key(thought, data));
            return;
        }
        self.slot(at, key(thought, data));
        let Some(slot) = self.said.remove(&key(thought, data)) else {
            return;
        };
        if !thought {
            self.last.clone_from(&text);
        }
        let item = self.item(slot.id, text_item(thought, text));
        at.out.completed(at.turn.clone(), item);
    }

    fn close_text(&mut self, at: &Place) {
        self.over.extend(self.said.keys().cloned());
        for ((thought, _, _), slot) in std::mem::take(&mut self.said) {
            if !thought {
                self.last.clone_from(&slot.text);
            }
            let item = self.item(slot.id, text_item(thought, slot.text));
            at.out.completed(at.turn.clone(), item);
        }
    }

    fn show(
        &self,
        at: &Place,
        id: &str,
        t: &tools::Tool,
        status: ToolStatus,
        output: Option<ToolOutput>,
    ) {
        let body = ItemBody::ToolCall {
            name: t.name.clone(),
            input: t.input.clone(),
            output,
            status,
            subagent: t.subagent.clone().map(Box::new),
        };
        let item = self.item(id.to_string(), body);
        if matches!(
            item.body,
            ItemBody::ToolCall {
                status: ToolStatus::Running,
                ..
            }
        ) {
            at.out.started(t.turn.clone(), item);
        } else {
            at.out.completed(t.turn.clone(), item);
        }
    }

    fn tool_begins(&mut self, at: &Place, data: &Value) {
        let (Some(id), Some(raw)) = (data["id"].as_str(), data["name"].as_str()) else {
            return;
        };
        if self.tools.contains_key(id) || self.ended.contains(id) {
            return;
        }
        let (name, input) = tools::view(at.folder, raw, &json!({}));
        let t = tools::Tool {
            raw: raw.to_string(),
            name,
            input,
            subagent: None,
            turn: at.turn.clone(),
            called: false,
        };
        self.tools.insert(id.to_string(), t);
    }

    fn tool_input(&self, at: &Place, data: &Value) {
        let (Some(id), Some(json)) = (data["id"].as_str(), data["delta"].as_str()) else {
            return;
        };
        if self.tools.get(id).is_none_or(|t| t.called) {
            return;
        }
        let delta = Delta::ToolInput { json: json.into() };
        let parent = self.parent.clone();
        at.out.delta(at.turn.clone(), id.into(), parent, delta);
    }

    fn tool_called(&mut self, at: &Place, data: &Value) {
        let Some(id) = data["id"].as_str() else {
            return;
        };
        let Some(mut t) = self.tools.remove(id) else {
            return;
        };
        let known = t.called;
        t.called = true;
        t.input = tools::view(at.folder, &t.raw, &data["input"]).1;
        if t.raw == "subagent" {
            t.subagent
                .get_or_insert_with(|| tools::subagent(&data["input"]));
        }
        if !known {
            self.show(at, id, &t, ToolStatus::Running, None);
        }
        self.tools.insert(id.to_string(), t);
    }

    fn tool_ended(&mut self, at: &Place, data: &Value, failed: bool) {
        let Some(id) = data["id"].as_str() else {
            return;
        };
        let Some(mut t) = self.tools.remove(id) else {
            return;
        };
        self.ended.insert(id.to_string());
        self.steps += 1;
        let metadata = &data["metadata"];
        let failed = failed || t.name == "Bash" && tools::broke(metadata);
        if t.name == "Edit" {
            tools::add_changes(at.folder, &mut t.input, metadata);
        }
        let left = metadata["status"] == "running" && metadata["shellID"].is_string();
        if (self.left.remove(id) || left) && !failed {
            self.held.push((id.to_string(), t));
            return;
        }
        let mut text = tools::text_of(&data["content"]);
        if text.is_empty() && failed {
            text = data["error"]["message"].as_str().unwrap_or_default().into();
        }
        let output = ToolOutput {
            text,
            is_error: failed,
            images: match at.out.take_tool_image(&t.name, &t.input) {
                ours if !ours.is_empty() => ours,
                _ => pictures::in_result(&data["content"]),
            },
            deferred: None,
        };
        let status = match data["error"]["type"].as_str() {
            _ if !failed => ToolStatus::Completed,
            Some("permission.rejected") => ToolStatus::Denied,
            _ => ToolStatus::Failed,
        };
        self.show(at, id, &t, status, Some(output));
        if t.name == SCRIPT {
            self.show_calls(at, id, &t, metadata);
        }
    }

    fn show_calls(&mut self, at: &Place, script: &str, t: &tools::Tool, metadata: &Value) {
        let calls = tools::calls(at.folder, metadata);
        for (n, call) in calls.into_iter().take(MOST_CALLS).enumerate() {
            let id = format!("{script}:{n}");
            if self.left.remove(&id) {
                let row = tools::Tool {
                    raw: "shell".into(),
                    name: call.name,
                    input: call.input,
                    ..t.clone()
                };
                self.show(at, &id, &row, ToolStatus::Running, None);
                self.held.push((id, row));
                continue;
            }
            let shown = call.name.starts_with("corra.") || call.kid.is_some();
            let output = at.out.take_tool_result(&call.name, &call.input);
            let subagent = call.kid.map(|kid| Subagent {
                session: Some(kid),
                ..tools::subagent(&call.input)
            });
            let parent = if shown {
                self.parent.clone()
            } else {
                Some(script.to_string())
            };
            let body = ItemBody::ToolCall {
                name: call.name,
                input: call.input,
                output: output.map(|r| ToolOutput {
                    text: r.text,
                    is_error: call.failed,
                    images: r.images,
                    deferred: None,
                }),
                status: if call.failed {
                    ToolStatus::Failed
                } else {
                    ToolStatus::Completed
                },
                subagent: subagent.map(Box::new),
            };
            let id = format!("{script}:{n}");
            at.out.completed(t.turn.clone(), Item { id, parent, body });
        }
    }

    pub(super) fn close(&mut self, at: &Place, status: ToolStatus) {
        self.close_text(at);
        if self.over.len() > MOST_OVER {
            self.over.clear();
            self.ended.clear();
        }
        for (id, t) in std::mem::take(&mut self.tools) {
            if t.called {
                self.show(at, &id, &t, status, None);
            }
        }
    }
}

fn key(thought: bool, data: &Value) -> Key {
    let message = data["assistantMessageID"].as_str().unwrap_or_default();
    let nth = data["ordinal"].as_u64().unwrap_or(0);
    (thought, message.to_string(), nth)
}

fn tokens(data: &Value, model: Option<&String>) -> Usage {
    let t = &data["tokens"];
    let n = |v: &Value| v.as_f64().map_or(0, |n| n.max(0.0) as u64);
    let thinking = n(&t["reasoning"]);
    let mut usage = Usage {
        input_tokens: n(&t["input"]),
        output_tokens: n(&t["output"]) + thinking,
        cache_read_tokens: n(&t["cache"]["read"]),
        cache_write_tokens: n(&t["cache"]["write"]),
        reasoning_tokens: (thinking > 0).then_some(thinking),
        ..Usage::default()
    };
    if let Some(model) = model {
        usage.models = vec![usage.of_model(model.clone())];
    }
    usage
}

fn in_context(used: &Usage) -> u64 {
    used.input_tokens + used.output_tokens + used.cache_read_tokens + used.cache_write_tokens
}

pub(super) async fn on_event(ctx: &SessionCtx, st: &mut State, event: &Value) {
    let kind = event["type"].as_str().unwrap_or_default();
    let data = &event["data"];
    match kind {
        "agent.updated" | "command.updated" | "model.updated" | "plugin.updated"
        | "provider.updated" => return relist_soon(st),
        "location.shutdown" => {
            st.tools_on = false;
            return;
        }
        "session.created" => return kid_made(ctx, st, data),
        "shell.created" => return shell_made(st, &data["info"]),
        "shell.exited" => {
            if let Some(id) = data["id"].as_str() {
                shell_ended(ctx, st, id, data).await;
            }
            return;
        }
        "experimental.job.updated" => return on_job(ctx, st, &data["info"]).await,
        "permission.asked" => return asks::on_permission(ctx, st, data).await,
        "permission.replied" => return asks::on_replied(ctx, st, data),
        "form.created" => return asks::on_form(ctx, st, &data["form"]).await,
        "form.replied" | "form.cancelled" => return asks::on_form_over(ctx, st, data),
        _ => {}
    }
    let Some(session) = data["sessionID"].as_str() else {
        return;
    };
    if session == st.session {
        on_main(ctx, st, kind, data).await;
    } else if st.kids.contains_key(session) {
        on_kid(ctx, st, session, kind, data);
    }
}

fn wake(ctx: &SessionCtx, st: &mut State) -> String {
    st.failed = None;
    st.finish = None;
    st.asked_to_compact = false;
    st.began = Some(Instant::now());
    let cause = st.wake_cause.take();
    let cause = cause.unwrap_or_else(|| "Continued on its own.".into());
    st.turns.wake(&ctx.out, &st.settings, Some(cause))
}

fn current(ctx: &SessionCtx, st: &mut State) -> String {
    match st.turns.open().cloned() {
        Some(turn) => turn,
        None => wake(ctx, st),
    }
}

async fn on_main(ctx: &SessionCtx, st: &mut State, kind: &str, data: &Value) {
    match kind {
        "session.execution.started" => {
            st.running = true;
            st.quiet_until = None;
            super::sign_in::drop_it(ctx, st).await;
            current(ctx, st);
            return;
        }
        "session.execution.succeeded" => {
            st.running = false;
            if !st.sent.is_empty() {
                st.quiet_until = Some(Instant::now() + SENT_STARTS_IN);
                return;
            }
            let (outcome, error) = ended_with(st);
            return finish(ctx, st, outcome, error).await;
        }
        "session.execution.failed" => {
            st.running = false;
            let error = &data["error"];
            st.limit_resets = resets_at(error);
            let why = failure(error);
            if super::sign_in::offer(ctx, st, error, &why).await {
                return;
            }
            return finish(ctx, st, TurnOutcome::Failed, Some(why)).await;
        }
        "session.execution.interrupted" => {
            st.running = false;
            return finish(ctx, st, TurnOutcome::Interrupted, None).await;
        }
        "session.inbox.delivered" => {
            if let Some(id) = data["inboxID"].as_str() {
                st.sent.remove(id);
            }
            return;
        }
        "session.renamed" => {
            let title = data["title"].as_str().unwrap_or_default().trim();
            if !title.is_empty() && !title.starts_with("New session - ") {
                ctx.out.title(title);
            }
            return;
        }
        "session.model.selected" => {
            let model = model_id(&data["model"]);
            let effort = data["model"]["variant"].as_str().map(String::from);
            if model.is_some() && (st.model != model || st.effort != effort) {
                (st.model, st.effort) = (model, effort);
                announce(ctx, st);
            }
            return;
        }
        "session.agent.selected" => {
            let agent = data["agent"].as_str().unwrap_or_default();
            if !agent.is_empty() && agent != super::permissions::agent_of(&st.mode) {
                st.mode = agent.to_string();
                announce(ctx, st);
            }
            return;
        }
        "session.retry.scheduled" => return on_retry(ctx, st, data),
        "session.compaction.started" => return compaction_began(ctx, st, data),
        "session.compaction.ended" => return compaction_ended(ctx, st, data, None),
        "session.compaction.failed" => {
            let why = data["error"]["message"].as_str();
            let why = why.unwrap_or("no reason given").to_string();
            return compaction_ended(ctx, st, data, Some(why));
        }
        _ => {}
    }
    if !is_step(kind) {
        return;
    }
    let turn = current(ctx, st);
    if matches!(kind, "session.step.ended" | "session.step.failed") {
        on_step(ctx, st, data).await;
        return;
    }
    if kind == "session.step.started" {
        return;
    }
    if kind == "session.tool.progress" {
        return on_progress(st, None, &turn, data);
    }
    if kind == "session.tool.success" {
        find_script_rows(st, None, data);
    }
    let mut scope = std::mem::take(&mut st.main);
    scope.step(&st.place(ctx, &turn), kind, data);
    st.main = scope;
    if kind == "session.tool.success" {
        tie_script(st, &turn, data);
        hold_rows(ctx, st, None);
    }
}

fn is_step(kind: &str) -> bool {
    [
        "session.step.",
        "session.text.",
        "session.reasoning.",
        "session.tool.",
    ]
    .iter()
    .any(|p| kind.starts_with(p))
}

async fn on_step(ctx: &SessionCtx, st: &mut State, data: &Value) {
    st.retry_said = None;
    let step = data["assistantMessageID"].as_str().unwrap_or_default();
    if !st.counted.insert(step.to_string()) {
        return;
    }
    if data["tokens"].is_object() {
        let used = tokens(data, st.model.as_ref());
        let now = in_context(&used);
        st.spent = add_usage(std::mem::take(&mut st.spent), used);
        if now > 0 {
            context_now(ctx, st, now);
        }
    }
    st.finish = data["finish"].as_str().map(String::from);
    let full = matches!((st.compact_next, st.context), (Some(at), Some(now)) if now >= at);
    if full && st.finish.as_deref() == Some("tool-calls") && st.compacting.is_none() {
        let said = st.link.server.post(&st.path("/compact"), json!({})).await;
        if said.is_ok() {
            st.compacts_from = st.context.take();
        }
        quietly(said);
    }
}

fn context_now(ctx: &SessionCtx, st: &mut State, now: u64) {
    st.context = Some(now);
    ctx.out.context(now, st.window());
    if let Some(c) = st.compacting.take_if(|c| c.took.is_some()) {
        st.compact_next = st.compact_at.map(|at| at.max(now + now / 5));
        let after = Some(now).filter(|now| Some(*now) != c.before);
        ctx.out.completed(c.turn.clone(), c.item(after, None));
    }
}

fn ended_with(st: &State) -> (TurnOutcome, Option<String>) {
    match st.finish.as_deref() {
        Some("length") => {
            let text = format!("{NAME} hit its output limit.");
            (TurnOutcome::Failed, Some(text))
        }
        Some("content-filter") => {
            let text = format!("{NAME} refused this request.");
            (TurnOutcome::Failed, Some(text))
        }
        _ => (TurnOutcome::Completed, None),
    }
}

pub(super) async fn finish(
    ctx: &SessionCtx,
    st: &mut State,
    outcome: TurnOutcome,
    error: Option<String>,
) {
    if !st.turns.is_open() {
        return;
    }
    let marker = past::marker_after(st).await;
    st.marker.clone_from(&marker);
    close(ctx, st, outcome, error, marker);
}

pub(super) fn close(
    ctx: &SessionCtx,
    st: &mut State,
    outcome: TurnOutcome,
    error: Option<String>,
    marker: Option<String>,
) {
    let Some(turn) = st.turns.open().cloned() else {
        return;
    };
    let status = if outcome == TurnOutcome::Completed {
        ToolStatus::Completed
    } else {
        ToolStatus::Failed
    };
    let mut scope = std::mem::take(&mut st.main);
    scope.close(&st.place(ctx, &turn), status);
    if let Some(c) = st.compacting.take_if(|c| c.took.is_none()) {
        let why = Some("The turn ended first".into());
        ctx.out.completed(c.turn.clone(), c.item(None, why));
    }
    let mut usage = std::mem::take(&mut st.spent);
    usage.duration_ms = st.began.take().map(|at| at.elapsed().as_millis() as u64);
    if usage.models.is_empty()
        && let Some(model) = &st.model
    {
        usage.models = vec![usage.of_model(model.clone())];
    }
    let resets = st.limit_resets.take();
    let resets = resets.filter(|_| outcome == TurnOutcome::Failed);
    let status = if outcome == TurnOutcome::Failed {
        ThreadStatus::Error
    } else {
        ThreadStatus::Idle
    };
    st.turns
        .end(&ctx.out, outcome, Some(usage), error, marker, resets);
    st.quiet_until = None;
    if st.asks.is_empty() {
        ctx.out.status(status);
    }
}

fn on_retry(ctx: &SessionCtx, st: &mut State, data: &Value) {
    let attempt = data["attempt"].as_u64().unwrap_or(0).saturating_sub(1);
    let error = data["error"]["message"].as_str().unwrap_or("no answer");
    let error = error.lines().next().unwrap_or_default().trim();
    if let Some((said, text)) = retry_news(st.retry_said, NAME, attempt, data["at"].as_i64(), error)
    {
        st.retry_said = Some(said);
        ctx.out.notice(NoticeLevel::Warning, text);
    }
}

impl Compacting {
    fn item(&self, after: Option<u64>, error: Option<String>) -> Item {
        Item {
            id: format!("compact:{}", self.id),
            parent: None,
            body: ItemBody::Compaction {
                trigger: Some(self.trigger.into()),
                pre_tokens: self.before,
                post_tokens: after,
                duration_ms: self.took,
                error,
            },
        }
    }
}

fn compaction_began(ctx: &SessionCtx, st: &mut State, data: &Value) {
    let turn = current(ctx, st);
    let mut scope = std::mem::take(&mut st.main);
    scope.close_text(&st.place(ctx, &turn));
    st.main = scope;
    let id = data["inputID"].as_str().map(String::from);
    let c = Compacting {
        id: id.unwrap_or_else(|| uuid::Uuid::now_v7().to_string()),
        turn,
        began: Instant::now(),
        trigger: if st.asked_to_compact {
            "manual"
        } else {
            "auto"
        },
        before: st.context.or(st.compacts_from.take()),
        took: None,
    };
    ctx.out.started(c.turn.clone(), c.item(None, None));
    st.compacting = Some(c);
}

fn compaction_ended(ctx: &SessionCtx, st: &mut State, data: &Value, failed: Option<String>) {
    if data["tokens"].is_object() {
        let used = tokens(data, st.model.as_ref());
        st.spent = add_usage(std::mem::take(&mut st.spent), used);
    }
    let Some(mut c) = st.compacting.take() else {
        return;
    };
    c.took = Some(c.began.elapsed().as_millis() as u64).filter(|ms| *ms > 0);
    let over = failed.is_some();
    ctx.out.completed(c.turn.clone(), c.item(None, failed));
    if over {
        let grown = c.before.map_or(0, |now| now + now / 5);
        st.compact_next = st.compact_at.map(|at| at.max(grown));
    } else {
        c.took.get_or_insert(1);
        st.context = None;
        st.compacting = Some(c);
    }
}

fn kid_made(ctx: &SessionCtx, st: &mut State, data: &Value) {
    if let Some(id) = data["sessionID"].as_str() {
        super::remember_session(ctx, id);
        st.kids.insert(id.to_string(), Kid::from_session(data));
    }
}

fn on_progress(st: &mut State, of: Option<&str>, turn: &str, data: &Value) {
    let Some(kid) = data["metadata"]["sessionID"].as_str() else {
        return;
    };
    let Some(call) = data["id"].as_str() else {
        return;
    };
    let scope = match of {
        Some(of) => st.kids.get_mut(of).map(|k| &mut k.scope),
        None => Some(&mut st.main),
    };
    let Some(sub) = scope
        .and_then(|s| s.tools.get_mut(call))
        .and_then(|t| t.subagent.as_mut())
    else {
        return;
    };
    sub.session = Some(kid.to_string());
    let sub = sub.clone();
    tie(st, kid, sub, turn, call);
}

fn tie(st: &mut State, kid: &str, sub: Subagent, turn: &str, call: &str) {
    let k = st.kids.entry(kid.to_string()).or_default();
    if k.owned && k.running {
        return;
    }
    k.owned = false;
    k.sub = sub;
    k.turn = turn.to_string();
    k.anchor = Some(call.to_string());
    k.scope.parent = Some(call.to_string());
    k.scope.prefix = Some(call.to_string());
}

fn tie_script(st: &mut State, turn: &str, data: &Value) {
    let Some(script) = data["id"].as_str() else {
        return;
    };
    let calls = tools::calls(&st.folder, &data["metadata"]);
    for (n, call) in calls.into_iter().take(MOST_CALLS).enumerate() {
        if let Some(kid) = call.kid {
            let sub = tools::subagent(&call.input);
            tie(st, &kid, sub, turn, &format!("{script}:{n}"));
        }
    }
}

fn kid_begins(ctx: &SessionCtx, st: &mut State, id: &str) {
    let turn = st.turns.open_or_last().unwrap_or_default();
    let Some(k) = st.kids.get_mut(id) else {
        return;
    };
    let anchor = match &k.anchor {
        Some(anchor) => anchor.clone(),
        None => {
            let anchor = format!("subagent:{id}");
            k.owned = true;
            k.turn = turn;
            k.sub.session = Some(id.to_string());
            k.scope.parent = Some(anchor.clone());
            k.scope.prefix = Some(anchor.clone());
            k.anchor = Some(anchor.clone());
            anchor
        }
    };
    k.running = true;
    k.began = now_ms();
    k.stopped = false;
    if k.owned {
        ctx.out.started(k.turn.clone(), stand_in(k, &anchor, None));
    }
    let work = BackgroundWork {
        id: anchor,
        kind: WorkKind::Agent,
        label: Some(k.sub.description.clone()),
        since: Some(now_ms()),
        until: None,
    };
    st.work.add(&ctx.out, work);
}

fn stand_in(k: &Kid, anchor: &str, status: Option<ToolStatus>) -> Item {
    Item {
        id: anchor.to_string(),
        parent: None,
        body: ItemBody::ToolCall {
            name: "Agent".into(),
            input: json!({ "description": k.sub.description, "prompt": k.sub.prompt }),
            output: None,
            status: status.unwrap_or(ToolStatus::Running),
            subagent: Some(Box::new(k.sub.clone())),
        },
    }
}

fn kid_ends(ctx: &SessionCtx, st: &mut State, id: &str, how: &str, error: Option<String>) {
    let Some(mut k) = st.kids.remove(id) else {
        return;
    };
    k.running = false;
    let anchor = k.anchor.clone().unwrap_or_default();
    let place = st.place(ctx, &k.turn);
    let status = if how == "completed" {
        ToolStatus::Completed
    } else {
        ToolStatus::Failed
    };
    k.scope.close(&place, status);
    let about = AboutAgent {
        background: true,
        model: k.sub.model.clone(),
        kind: k.sub.kind.clone(),
        tokens: k.used,
        tool_uses: Some(k.scope.steps),
        duration_ms: Some((now_ms() - k.began).max(0) as u64),
    };
    ctx.out.about_agent(&k.turn, &anchor, about);
    let text = match error {
        Some(error) => error,
        None if how == "stopped" => String::new(),
        None => k.scope.last.clone(),
    };
    let result = Item {
        id: format!("task:{anchor}"),
        parent: Some(anchor.clone()),
        body: ItemBody::TaskResult {
            status: how.into(),
            summary: None,
            text,
        },
    };
    ctx.out.completed(k.turn.clone(), result);
    if k.owned {
        let item = stand_in(&k, &anchor, Some(status));
        ctx.out.completed(k.turn.clone(), item);
    }
    st.work.end(&ctx.out, &anchor);
    if !st.turns.is_open() && how != "stopped" {
        let did = if how == "completed" { "finished" } else { how };
        let cause = format!("Background agent {did}: {}", k.sub.description);
        st.wake_cause = Some(cause);
    }
    st.kids.insert(id.to_string(), k);
}

fn on_kid(ctx: &SessionCtx, st: &mut State, id: &str, kind: &str, data: &Value) {
    match kind {
        "session.execution.started" => return kid_begins(ctx, st, id),
        "session.execution.succeeded" => return kid_ends(ctx, st, id, "completed", None),
        "session.execution.failed" => {
            let why = failure(&data["error"]);
            return kid_ends(ctx, st, id, "failed", Some(why));
        }
        "session.execution.interrupted" => return kid_ends(ctx, st, id, "stopped", None),
        "session.step.started" => {
            if let Some(k) = st.kids.get_mut(id) {
                k.sub.model = model_id(&data["model"]);
            }
            return;
        }
        "session.step.ended" | "session.step.failed" => {
            let model = st.kids.get(id).and_then(|k| k.sub.model.clone());
            let step = data["assistantMessageID"].as_str().unwrap_or_default();
            if data["tokens"].is_object() && st.counted.insert(step.to_string()) {
                let used = tokens(data, model.as_ref().or(st.model.as_ref()));
                if let Some(k) = st.kids.get_mut(id) {
                    k.used = Some(in_context(&used)).filter(|n| *n > 0);
                }
                st.spent = add_usage(std::mem::take(&mut st.spent), used);
            }
            return;
        }
        _ => {}
    }
    let Some(turn) = st.kids.get(id).map(|k| k.turn.clone()) else {
        return;
    };
    if kind == "session.tool.progress" {
        return on_progress(st, Some(id), &turn, data);
    }
    if kind == "session.tool.success" {
        find_script_rows(st, Some(id), data);
    }
    let Some(mut k) = st.kids.remove(id) else {
        return;
    };
    k.scope.step(&st.place(ctx, &turn), kind, data);
    st.kids.insert(id.to_string(), k);
    if kind == "session.tool.success" {
        tie_script(st, &turn, data);
        hold_rows(ctx, st, Some(id));
    }
}

fn shell_made(st: &mut State, info: &Value) {
    let Some(id) = info["id"].as_str() else {
        return;
    };
    let text = |v: &Value| v.as_str().map(String::from);
    let shell = Shell {
        session: text(&info["metadata"]["sessionID"])
            .or_else(|| text(&info["sessionID"]))
            .unwrap_or_default(),
        call: text(&info["metadata"]["callID"]),
        command: text(&info["command"]).unwrap_or_default(),
        work: None,
        row: None,
    };
    st.shells.insert(id.to_string(), shell);
}

async fn on_job(ctx: &SessionCtx, st: &mut State, info: &Value) {
    let Some(id) = info["id"].as_str().filter(|_| info["kind"] == "shell") else {
        return;
    };
    if info["status"] == "running" {
        left_running(ctx, st, id, info);
    } else {
        let killed = info["status"] == "cancelled";
        let exit = killed.then(|| json!({ "status": "killed" }));
        shell_ended(ctx, st, id, &exit.unwrap_or_default()).await;
    }
}

fn scope_of<'a>(st: &'a mut State, kid: Option<&str>) -> &'a mut Scope {
    match kid.and_then(|k| st.kids.get_mut(k)) {
        Some(k) => &mut k.scope,
        None => &mut st.main,
    }
}

fn command_work(id: &str, command: &str, since: Option<i64>) -> BackgroundWork {
    BackgroundWork {
        id: id.to_string(),
        kind: WorkKind::Command,
        label: Some(command.to_string()),
        since: since.or_else(|| Some(now_ms())),
        until: None,
    }
}

fn left_running(ctx: &SessionCtx, st: &mut State, id: &str, info: &Value) {
    if !st.shells.contains_key(id) {
        shell_made(st, info);
    }
    let Some(shell) = st.shells.get(id).filter(|s| s.work.is_none()) else {
        return;
    };
    let (session, call, command) = (
        shell.session.clone(),
        shell.call.clone(),
        shell.command.clone(),
    );
    let scope = scope_of(st, Some(&session));
    let row = call.filter(|c| scope.tools.get(c).is_some_and(|t| t.name == "Bash"));
    scope.left.extend(row.clone());
    let work = row.unwrap_or_else(|| id.to_string());
    let since = info["time"]["started"].as_f64().map(|at| at as i64);
    st.work.add(&ctx.out, command_work(&work, &command, since));
    if let Some(shell) = st.shells.get_mut(id) {
        shell.work = Some(work);
    }
}

fn find_script_rows(st: &mut State, kid: Option<&str>, data: &Value) {
    let Some(script) = data["id"].as_str() else {
        return;
    };
    let calls = tools::calls(&st.folder, &data["metadata"]);
    let mut rows = vec![];
    for (n, call) in calls.iter().take(MOST_CALLS).enumerate() {
        if call.name != "Bash" || call.input["background"] != true {
            continue;
        }
        let waits = st.shells.iter_mut().find(|(id, s)| {
            s.call.as_deref() == Some(script)
                && s.work.as_ref() == Some(*id)
                && call.input["command"] == s.command.as_str()
        });
        if let Some((_, shell)) = waits {
            let row = format!("{script}:{n}");
            shell.work = Some(row.clone());
            rows.push(row);
        }
    }
    scope_of(st, kid).left.extend(rows);
}

fn hold_rows(ctx: &SessionCtx, st: &mut State, kid: Option<&str>) {
    let scope = scope_of(st, kid);
    let parent = scope.parent.clone();
    for (row, tool) in std::mem::take(&mut scope.held) {
        let found = st.shells.iter_mut().find(|(_, s)| match &s.work {
            Some(work) => *work == row,
            None => s.call.as_ref() == Some(&row),
        });
        let Some((id, shell)) = found else {
            let item = row_item(&row, tool, parent.clone(), None);
            ctx.out.completed(item.0, item.1);
            continue;
        };
        if !st.work.has(&row, WorkKind::Command) {
            st.work.end(&ctx.out, id);
            let work = command_work(&row, &shell.command, None);
            st.work.add(&ctx.out, work);
        }
        shell.work = Some(row);
        shell.row = Some((tool, parent.clone()));
    }
}

fn row_item(
    id: &str,
    tool: tools::Tool,
    parent: Option<String>,
    output: Option<ToolOutput>,
) -> (String, Item) {
    let failed = output.as_ref().is_some_and(|o| o.is_error);
    let body = ItemBody::ToolCall {
        name: tool.name,
        input: tool.input,
        output,
        status: if failed {
            ToolStatus::Failed
        } else {
            ToolStatus::Completed
        },
        subagent: None,
    };
    let id = id.to_string();
    (tool.turn, Item { id, parent, body })
}

async fn output_of(st: &State, id: &str, exit: &Value) -> ToolOutput {
    let folder = st.link.folder();
    let at = [("location[directory]", folder.as_str())];
    let path = format!("/api/shell/{}/output", part(id));
    let said = st.link.server.get(&path, &at).await;
    let mut text = match &said {
        Ok(said) => said["data"]["output"].as_str().unwrap_or_default(),
        Err(_) => "",
    }
    .trim_end()
    .to_string();
    let code = exit["exit"].as_f64().filter(|c| *c != 0.0);
    if let Some(code) = code {
        text.push_str(&format!("\nExit code: {code}"));
    } else if exit["status"] == "killed" {
        text.push_str("\nStopped.");
    }
    ToolOutput {
        text: text.trim_start_matches('\n').to_string(),
        is_error: code.is_some(),
        images: vec![],
        deferred: None,
    }
}

async fn shell_ended(ctx: &SessionCtx, st: &mut State, id: &str, exit: &Value) {
    let Some(shell) = st.shells.remove(id) else {
        return;
    };
    let Some(work) = shell.work else { return };
    let scope = scope_of(st, Some(&shell.session));
    scope.left.remove(&work);
    if let Some((tool, parent)) = shell.row {
        let output = output_of(st, id, exit).await;
        let (turn, item) = row_item(&work, tool, parent, Some(output));
        ctx.out.completed(turn, item);
    }
    st.work.end(&ctx.out, &work);
    if !st.turns.is_open() {
        st.wake_cause = Some("Background command finished.".into());
    }
}

pub(super) fn all_over(ctx: &SessionCtx, st: &mut State) {
    for (_, shell) in std::mem::take(&mut st.shells) {
        if let (Some(work), Some((tool, parent))) = (shell.work, shell.row) {
            let (turn, item) = row_item(&work, tool, parent, None);
            ctx.out.completed(turn, item);
        }
    }
    let kids = st.kids.iter().filter(|(_, k)| k.running);
    let kids: Vec<String> = kids.map(|(id, _)| id.clone()).collect();
    for kid in kids {
        kid_ends(ctx, st, &kid, "stopped", None);
    }
    st.work.set(&ctx.out, vec![]);
}

pub(super) async fn stop_task(ctx: &SessionCtx, st: &mut State, tool: &str) {
    let kid = st
        .kids
        .iter()
        .find(|(_, k)| k.running && k.anchor.as_deref() == Some(tool))
        .map(|(id, k)| (id.clone(), format!("subagent \"{}\"", k.sub.description)));
    let shell = st
        .shells
        .iter()
        .find(|(_, s)| s.work.as_deref() == Some(tool))
        .map(|(id, s)| (id.clone(), format!("background command `{}`", s.command)));
    let Some((job, what)) = kid.or(shell) else {
        return;
    };
    if let Some(k) = st.kids.get_mut(&job) {
        k.stopped = true;
    }
    if !cancel_job(st, &job).await {
        let text = format!("{NAME} couldn't stop the {what}.");
        ctx.out.notice(NoticeLevel::Warning, text);
        return;
    }
    let told = format!("{NOTE}The user stopped the {what}. Don't start it again unless they ask.");
    let body = json!({ "text": told, "resume": false });
    quietly(st.link.server.post(&st.path("/synthetic"), body).await);
}

pub(super) async fn catch_up(ctx: &SessionCtx, st: &mut State) {
    for _ in 0..CATCHES_UP_IN {
        match missed(ctx, st).await {
            Ok(()) => return,
            Err(e) => tracing::debug!("couldn't see what OpenCode did meanwhile: {e}"),
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tracing::warn!("OpenCode's events have a gap");
}

async fn missed(ctx: &SessionCtx, st: &mut State) -> Result<(), Refused> {
    let server = st.link.server.clone();
    let folder = st.link.folder();
    let shells = server
        .get("/api/shell", &[("location[directory]", folder.as_str())])
        .await?;
    for shell in shells["data"].as_array().into_iter().flatten() {
        let id = shell["id"].as_str().unwrap_or_default();
        if !st.shells.contains_key(id) {
            shell_made(st, shell);
        }
    }
    let own = st.session.clone();
    let active = server.get("/api/session/active", &[]).await?;
    let working = |id: &str| active["data"].get(id).is_some();
    let waiting = server.get(&st.path("/inbox"), &[]).await?;
    let waiting = waiting["data"].as_array().cloned().unwrap_or_default();
    st.sent
        .retain(|inbox, _| waiting.iter().any(|w| w["id"] == inbox.as_str()));
    let kids = [("parentID", own.as_str()), ("limit", "100")];
    let kids = server.get("/api/session", &kids).await?;
    for k in kids["data"].as_array().into_iter().flatten() {
        let id = k["id"].as_str().unwrap_or_default();
        if !st.kids.contains_key(id) {
            st.link.own(id);
            st.kids.insert(id.to_string(), Kid::from_session(k));
        }
    }
    let mut sessions = vec![own.clone()];
    sessions.extend(st.kids.keys().cloned());
    for session in sessions {
        let was = if session == own {
            st.running
        } else {
            st.kids.get(&session).is_some_and(|k| k.running)
        };
        if !was && !working(&session) {
            continue;
        }
        let said = |kind: &str, data: Value| json!({ "type": kind, "data": with(&session, data) });
        let mut events = vec![];
        if !was {
            events.push(said("session.execution.started", json!({})));
        }
        let recent = [("order", "desc"), ("limit", "100")];
        let path = session_path(&session, "/message");
        let recent = server.get(&path, &recent).await?;
        let mut recent = recent["data"].as_array().cloned().unwrap_or_default();
        recent.reverse();
        let last = recent.last().map(|m| m["id"].clone());
        let from = recent
            .iter()
            .rposition(|m| m["type"] == "idle" && Some(&m["id"]) != last.as_ref());
        let recent = &recent[from.map_or(0, |at| at + 1)..];
        for m in recent.iter().filter(|m| m["type"] == "assistant") {
            let steps = past::steps(m).into_iter();
            events.extend(steps.map(|(kind, data)| said(kind, data)));
        }
        if !working(&session) {
            events.push(match recent.last().and_then(|m| m["outcome"].as_str()) {
                Some("failed") => {
                    let error = recent.iter().rev().find_map(|m| m.get("error"));
                    said("session.execution.failed", json!({ "error": error }))
                }
                Some("interrupted") => said("session.execution.interrupted", json!({})),
                _ => said("session.execution.succeeded", json!({})),
            });
        }
        for event in events {
            Box::pin(on_event(ctx, st, &event)).await;
        }
    }
    asks_and_commands(ctx, st).await
}

fn with(session: &str, mut data: Value) -> Value {
    data["sessionID"] = json!(session);
    data
}

async fn asks_and_commands(ctx: &SessionCtx, st: &mut State) -> Result<(), Refused> {
    let (server, session) = (st.link.server.clone(), st.session.clone());
    for (what, form) in [("/permission", false), ("/form", true)] {
        let waiting = server.get(&session_path(&session, what), &[]).await?;
        let waiting = waiting["data"].as_array().cloned();
        for ask in waiting.unwrap_or_default() {
            if form {
                asks::on_form(ctx, st, &ask).await;
            } else {
                asks::on_permission(ctx, st, &ask).await;
            }
        }
    }
    let query = [
        ("sessionID", session.as_str()),
        ("descendants", "true"),
        ("kind", "shell"),
        ("status", "running"),
    ];
    let jobs = server.get("/api/experimental/job", &query).await?;
    let jobs = jobs["data"].as_array().cloned().unwrap_or_default();
    for job in &jobs {
        on_job(ctx, st, job).await;
    }
    let left = st.shells.iter().filter(|(_, s)| s.work.is_some());
    let gone: Vec<String> = left
        .map(|(id, _)| id.clone())
        .filter(|id| jobs.iter().all(|j| j["id"] != id.as_str()))
        .collect();
    for id in gone {
        shell_ended(ctx, st, &id, &json!({})).await;
    }
    Ok(())
}
