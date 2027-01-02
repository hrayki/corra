use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use corra_core::notes::NOTE;
use corra_proto::images::{HeldImages, ImageLimits, ImageRef};
use corra_proto::mcp::{Progress, ToolPart};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::AgentOut;
use super::acp::SCRIPT;
use super::mcp::answer::{Fitted, stored};

#[derive(Clone)]
pub struct Out {
    tx: mpsc::UnboundedSender<AgentOut>,
    held: Arc<Mutex<HeldImages>>,
    limits: Arc<ImageLimits>,
    parked: Arc<Mutex<Vec<Parked>>>,
    model: Arc<Mutex<Option<String>>>,
    steps: Arc<Mutex<Vec<Running>>>,
}

#[derive(Clone, Debug, Default)]
pub struct Step {
    pub call: Option<String>,
    pub name: String,
    pub input: Value,
}

struct Running {
    item: String,
    parent: Option<String>,
    name: String,
    input: Value,
}

struct Parked {
    step: Step,
    text: String,
    images: Vec<ImageRef>,
    parts: Vec<ToolPart>,
    whole: bool,
}

impl Parked {
    fn is_of(&self, tool: &str, input: Option<&Value>) -> bool {
        plain(&self.step.name) == plain(tool) && input.is_none_or(|i| self.step.input == *i)
    }
}

fn plain(tool: &str) -> String {
    match tool.split_once('.') {
        Some((server, tool)) => mcp_tool_name(server, tool),
        None => tool.to_string(),
    }
}

const MOST_PARKED: usize = 100;

pub struct ToolResult {
    pub text: String,
    pub images: Vec<InputPart>,
    pub parts: Vec<ToolPart>,
    pub whole: bool,
}

#[derive(Default)]
pub struct AboutAgent {
    pub background: bool,
    pub model: Option<String>,
    pub kind: Option<String>,
    pub tokens: Option<u64>,
    pub tool_uses: Option<u64>,
    pub duration_ms: Option<u64>,
}

pub enum Lasts {
    ThisThread,
    ThisTurn,
    OneReply,
}

pub struct ModelSwitch<'a> {
    pub agent: AgentKind,
    pub from: &'a str,
    pub to: &'a str,
    pub why: &'a str,
    pub told: &'a str,
    pub lasts: Lasts,
}

impl ModelSwitch<'_> {
    fn text(&self) -> String {
        let agent = self.agent.harness().name;
        let (from, to) = (self.from, self.to);
        let (did, next) = match self.lasts {
            Lasts::ThisThread => (
                format!("switched this thread from {from} to {to}"),
                format!("It stays on {to} until you pick another model."),
            ),
            Lasts::ThisTurn => (
                format!("ran this turn on {to} instead of {from}"),
                format!("The next turn asks for {from} again."),
            ),
            Lasts::OneReply => (
                format!("used {to} instead of {from} for a subagent's reply"),
                String::new(),
            ),
        };
        let first = [agent.as_str(), &did, self.why].join(" ");
        let told = self.told.trim();
        [&format!("{}.", first.trim_end()), told, &next]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

impl Out {
    pub fn model_switched(&self, switch: &ModelSwitch) {
        self.notice(NoticeLevel::Warning, switch.text());
    }

    pub fn new(tx: mpsc::UnboundedSender<AgentOut>) -> Out {
        Out::holding(tx, ImageLimits::default(), HeldImages::default())
    }

    pub fn holding(
        tx: mpsc::UnboundedSender<AgentOut>,
        limits: ImageLimits,
        held: HeldImages,
    ) -> Out {
        Out {
            tx,
            held: Arc::new(Mutex::new(held)),
            limits: Arc::new(limits),
            parked: Arc::default(),
            model: Arc::default(),
            steps: Arc::default(),
        }
    }

    pub fn model(&self) -> Option<String> {
        self.model.lock().unwrap().clone()
    }

    pub fn uses_model(&self, model: Option<&String>) {
        if let Some(m) = model {
            *self.model.lock().unwrap() = Some(m.clone());
        }
    }

    pub fn held(&self) -> HeldImages {
        let mut held = *self.held.lock().unwrap();
        for p in self.parked.lock().unwrap().iter() {
            for image in &p.images {
                held.add(image, &self.limits);
            }
        }
        held
    }

    pub fn park_tool_result(
        &self,
        tool: String,
        input: Value,
        text: String,
        image: Option<ImageRef>,
    ) {
        self.park(Parked {
            step: Step {
                call: None,
                name: tool,
                input,
            },
            text,
            images: image.into_iter().collect(),
            parts: vec![],
            whole: false,
        });
    }

    pub fn park_answer(&self, step: Step, answer: Fitted) {
        self.park(Parked {
            step,
            text: answer.text,
            images: answer.images,
            parts: answer.parts,
            whole: true,
        });
    }

    fn park(&self, result: Parked) {
        let mut parked = self.parked.lock().unwrap();
        if parked.len() >= MOST_PARKED
            && let Some(old) = parked.iter().position(|p| p.images.is_empty())
        {
            parked.remove(old);
        }
        parked.push(result);
    }

    pub fn progress(&self, step: &Step, turn: &str, now: Progress) {
        let found = {
            let steps = self.steps.lock().unwrap();
            let by = |fits: &dyn Fn(&Running) -> bool| steps.iter().rev().find(|s| fits(s));
            by(&|s| step.call.as_ref() == Some(&s.item))
                .or_else(|| by(&|s| plain(&s.name) == plain(&step.name) && s.input == step.input))
                .or_else(|| by(&|s| plain(&s.name) == plain(&step.name)))
                .or_else(|| by(&|s| s.name == SCRIPT))
                .map(|s| (s.item.clone(), s.parent.clone()))
        };
        if let Some((item, parent)) = found {
            self.delta(turn.to_string(), item, parent, Delta::Progress { now });
        }
    }

    fn note_step(&self, e: &Event) {
        let (Event::ItemStarted { item, .. } | Event::ItemCompleted { item, .. }) = e else {
            return;
        };
        let ItemBody::ToolCall { name, input, .. } = &item.body else {
            return;
        };
        let mut steps = self.steps.lock().unwrap();
        steps.retain(|s| s.item != item.id);
        if matches!(e, Event::ItemStarted { .. }) && (name.contains('.') || name == SCRIPT) {
            steps.push(Running {
                item: item.id.clone(),
                parent: item.parent.clone(),
                name: name.clone(),
                input: input.clone(),
            });
        }
    }

    pub fn take_tool_result(&self, tool: &str, input: &Value) -> Option<ToolResult> {
        self.take_result_of("", tool, input)
    }

    fn take_result_of(&self, item: &str, tool: &str, input: &Value) -> Option<ToolResult> {
        let steps = self.steps.lock().unwrap();
        let of_another = |p: &Parked| {
            let mut others = steps.iter().filter(|s| s.item != item);
            others.any(|s| p.is_of(&s.name, Some(&s.input)))
        };
        let mut parked = self.parked.lock().unwrap();
        let by = |fits: &dyn Fn(&Parked) -> bool| parked.iter().position(fits);
        let unnamed = |p: &Parked| p.step.call.is_none();
        let at = by(&|p| p.step.call.as_deref() == Some(item))
            .or_else(|| by(&|p| unnamed(p) && p.is_of(tool, Some(input))))
            .or_else(|| by(&|p| unnamed(p) && p.is_of(tool, None) && !of_another(p)));
        let found = parked.remove(at?);
        Some(ToolResult {
            text: found.text,
            images: stored(found.images),
            parts: found.parts,
            whole: found.whole,
        })
    }

    pub fn settle(
        &self,
        item: &str,
        tool: &str,
        input: &Value,
        status: ToolStatus,
        mut output: ToolOutput,
    ) -> ToolOutput {
        if status == ToolStatus::Denied {
            return output;
        }
        let Some(ours) = self.take_result_of(item, tool, input) else {
            return output;
        };
        if !ours.images.is_empty() || ours.whole {
            output.images = ours.images;
        }
        if ours.whole {
            output.text = ours.text;
            output.parts = ours.parts;
        }
        output
    }

    fn send(&self, o: AgentOut) {
        if self.tx.send(o).is_err() {
            tracing::debug!("nothing listens to this session any more");
        }
    }

    pub fn event(&self, e: Event) {
        if let Event::Session { model, .. } = &e {
            self.uses_model(model.as_ref());
        }
        self.note_step(&e);
        e.hold_images(&mut self.held.lock().unwrap(), &self.limits);
        self.send(AgentOut::Event(e));
    }

    pub fn status(&self, s: ThreadStatus) {
        self.send(AgentOut::Status(s));
    }

    pub fn title(&self, title: &str) {
        self.send(AgentOut::Title(title.to_string()));
    }

    pub fn delta(&self, turn: String, item: String, parent: Option<String>, delta: Delta) {
        self.send(AgentOut::Delta {
            turn,
            item,
            parent,
            delta,
        });
    }

    pub fn usage(&self, u: AgentUsage) {
        self.send(AgentOut::Usage(u));
    }

    pub fn saying(&self) -> super::Say {
        let out = self.clone();
        Box::new(move |text| out.notice(NoticeLevel::Info, text))
    }

    pub fn exited(&self, error: Option<String>) {
        self.send(AgentOut::Exited { error });
    }

    pub fn notice(&self, level: NoticeLevel, text: impl Into<String>) {
        self.event(Event::Notice {
            level,
            text: text.into(),
        });
    }

    pub fn started(&self, turn: String, item: Item) {
        self.event(Event::ItemStarted { turn, item });
    }

    pub fn completed(&self, turn: String, item: Item) {
        self.event(Event::ItemCompleted { turn, item });
    }

    pub fn user_message(&self, turn: &str, message: &str, input: Vec<InputPart>) {
        self.completed(
            turn.to_string(),
            Item {
                id: format!("{message}:input"),
                parent: None,
                body: ItemBody::UserMessage { content: input },
            },
        );
    }

    pub fn unread(&self, message: &str) {
        self.event(Event::Unread {
            item: format!("{message}:input"),
        });
    }

    pub fn about_agent(&self, turn: &str, call: &str, about: AboutAgent) {
        self.completed(
            turn.to_string(),
            Item {
                id: format!("agent:{call}"),
                parent: Some(call.to_string()),
                body: ItemBody::AgentInfo {
                    background: about.background,
                    model: about.model,
                    kind: about.kind,
                    tokens: about.tokens,
                    tool_uses: about.tool_uses,
                    duration_ms: about.duration_ms,
                },
            },
        );
    }

    pub fn todos(&self, turn: &str, todos: Vec<Todo>) {
        self.completed(
            turn.to_string(),
            Item {
                id: format!("{turn}:todos"),
                parent: None,
                body: ItemBody::Todos { todos },
            },
        );
    }

    pub fn context(&self, used: u64, window: Option<u64>) {
        self.event(Event::Status {
            context: Some(ContextUse {
                used_tokens: used,
                window_tokens: window,
            }),
            background: None,
            agents: None,
            working: None,
            commands: None,
            work: None,
            starting: None,
        });
    }

    pub fn work(&self, work: Vec<BackgroundWork>) {
        self.event(Event::work(work));
    }

    pub fn starting(&self, doing: impl Into<String>) {
        self.event(Event::starting(doing));
    }
}

#[derive(Default)]
pub struct Turns {
    pub session_lost: bool,
    open: Option<String>,
    last: Option<String>,
    woken: u64,
}

impl Turns {
    pub fn open(&self) -> Option<&String> {
        self.open.as_ref()
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn last(&self) -> Option<&String> {
        self.last.as_ref()
    }

    pub fn open_or_last(&self) -> Option<String> {
        self.open.clone().or_else(|| self.last.clone())
    }

    pub fn start(
        &mut self,
        out: &Out,
        turn: String,
        input: Vec<InputPart>,
        settings: &AgentSettings,
    ) {
        out.event(Event::TurnStarted {
            turn: turn.clone(),
            input: input.clone(),
            settings: settings.clone(),
            cause: None,
        });
        out.user_message(&turn, &turn, input);
        self.last = Some(turn.clone());
        self.open = Some(turn);
        out.status(ThreadStatus::Running);
    }

    pub fn wake(&mut self, out: &Out, settings: &AgentSettings, cause: Option<String>) -> String {
        self.woken += 1;
        let turn = format!("t{}-{}", now_ms(), self.woken);
        out.event(Event::TurnStarted {
            turn: turn.clone(),
            input: vec![],
            settings: settings.clone(),
            cause,
        });
        self.last = Some(turn.clone());
        self.open = Some(turn.clone());
        out.status(ThreadStatus::Running);
        turn
    }

    pub fn end(
        &mut self,
        out: &Out,
        outcome: TurnOutcome,
        usage: Option<Usage>,
        error: Option<String>,
        anchor: Option<String>,
        resets_at: Option<i64>,
    ) {
        if let Some(turn) = self.open.take() {
            out.event(Event::TurnCompleted {
                turn,
                outcome,
                usage,
                error,
                anchor,
                resets_at,
                summary: None,
                session_lost: std::mem::take(&mut self.session_lost),
            });
        }
    }
}

pub struct Asks<T> {
    open: HashMap<String, T>,
}

impl<T> Default for Asks<T> {
    fn default() -> Self {
        Asks {
            open: HashMap::new(),
        }
    }
}

impl<T> Asks<T> {
    pub fn ask(&mut self, out: &Out, id: String, turn: String, request: AgentRequest, pending: T) {
        self.open.insert(id.clone(), pending);
        out.event(Event::Request { id, turn, request });
        out.status(ThreadStatus::Waiting);
    }

    pub fn take(&mut self, id: &str) -> Option<T> {
        self.open.remove(id)
    }

    pub fn resolved(&self, out: &Out, id: &str, response: RequestResponse, turn_open: bool) {
        out.event(Event::RequestResolved {
            id: id.to_string(),
            response,
        });
        if self.open.is_empty() && turn_open {
            out.status(ThreadStatus::Running);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    pub fn ids(&self) -> Vec<String> {
        self.open.keys().cloned().collect()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &T)> {
        self.open.iter()
    }
}

#[derive(Default)]
pub struct Work {
    list: Vec<BackgroundWork>,
}

impl Work {
    pub fn set(&mut self, out: &Out, work: Vec<BackgroundWork>) {
        let same = work.len() == self.list.len()
            && work
                .iter()
                .zip(&self.list)
                .all(|(a, b)| a.id == b.id && a.kind == b.kind);
        if same {
            return;
        }
        self.list = work
            .into_iter()
            .map(|w| match self.list.iter().find(|o| o.id == w.id) {
                Some(old) => BackgroundWork {
                    since: old.since,
                    ..w
                },
                None => w,
            })
            .collect();
        out.work(self.list.clone());
    }

    pub fn add(&mut self, out: &Out, w: BackgroundWork) {
        let mut work: Vec<BackgroundWork> =
            self.list.iter().filter(|o| o.id != w.id).cloned().collect();
        work.push(w);
        self.set(out, work);
    }

    pub fn end(&mut self, out: &Out, id: &str) {
        if self.list.iter().any(|w| w.id == id) {
            let work = self.list.iter().filter(|w| w.id != id).cloned().collect();
            self.set(out, work);
        }
    }

    pub fn has(&self, id: &str, kind: WorkKind) -> bool {
        self.list.iter().any(|w| w.id == id && w.kind == kind)
    }

    pub fn ids_of(&self, kind: WorkKind) -> Vec<String> {
        self.list
            .iter()
            .filter(|w| w.kind == kind)
            .map(|w| w.id.clone())
            .collect()
    }
}

pub fn image_data(i: &ImageRef, shelf: &crate::images::Shelf) -> Result<String> {
    use base64::Engine;
    Ok(base64::engine::general_purpose::STANDARD.encode(shelf.read(&i.sha256)?))
}

fn image_blocks(
    i: &ImageRef,
    shelf: &crate::images::Shelf,
    image: &impl Fn(&ImageRef, &crate::images::Shelf) -> Result<Value>,
) -> Vec<Value> {
    let said = |text: String| json!({ "type": "text", "text": text });
    let shown = match image(i, shelf) {
        Ok(shown) => shown,
        Err(e) => {
            tracing::warn!("couldn't read an image for the agent: {e:#}");
            let name = i.name.as_deref().unwrap_or("An image");
            return vec![said(format!(
                "{name} was left out: this machine doesn't have it."
            ))];
        }
    };
    let mut out = vec![];
    if let (Some(name), Some(path)) = (&i.name, &i.path) {
        out.push(said(format!(
            "Attached image {name}, its original at {path}:"
        )));
    }
    out.push(shown);
    out
}

pub fn after_note(parts: &[Value]) -> &[Value] {
    match parts {
        [note, rest @ ..]
            if !rest.is_empty() && note["text"].as_str().is_some_and(|t| t.starts_with(NOTE)) =>
        {
            after_note(rest)
        }
        _ => parts,
    }
}

pub fn with_exit_code(output: String, code: i64) -> String {
    let said = [
        format!("xit code: {code}"),
        format!("xited with code {code}"),
    ];
    if code == 0 || said.iter().any(|s| output.contains(s)) {
        return output;
    }
    format!("{}\nExit code: {code}", output.trim_end())
        .trim_start()
        .to_string()
}

const DICTATED: &str = "(The message below was dictated, so a word may be misheard. Read names, commands and punctuation the way that makes sense here.)";

pub fn content(
    note: Option<&str>,
    input: &[InputPart],
    shelf: &crate::images::Shelf,
    image: impl Fn(&ImageRef, &crate::images::Shelf) -> Result<Value>,
) -> Vec<Value> {
    let note = note.map(|text| json!({ "type": "text", "text": text }));
    let said = input
        .iter()
        .flat_map(|p| match p {
            InputPart::Dictated => vec![json!({ "type": "text", "text": DICTATED })],
            InputPart::Sender { .. } => p
                .sender_line()
                .map(|text| json!({ "type": "text", "text": text }))
                .into_iter()
                .collect(),
            InputPart::Text { text } => vec![json!({ "type": "text", "text": text })],
            InputPart::StoredImage(i) => image_blocks(i, shelf, &image),
            InputPart::File {
                name, path, size, ..
            } => {
                vec![json!({ "type": "text", "text": format!("Attached file {name} ({size} bytes): {path}") })]
            }
        });
    note.into_iter().chain(said).collect()
}

fn add_cost(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
    }
}

fn add_count(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (None, None) => None,
        (x, y) => Some(x.unwrap_or(0) + y.unwrap_or(0)),
    }
}

pub fn add_usage(a: Usage, b: Usage) -> Usage {
    let mut models = a.models;
    for m in b.models {
        match models.iter_mut().find(|x| x.model == m.model) {
            Some(x) => {
                x.input_tokens += m.input_tokens;
                x.output_tokens += m.output_tokens;
                x.cache_read_tokens += m.cache_read_tokens;
                x.cache_write_tokens += m.cache_write_tokens;
                x.cost_usd = add_cost(x.cost_usd, m.cost_usd);
                x.reasoning_tokens = add_count(x.reasoning_tokens, m.reasoning_tokens);
            }
            None => models.push(m),
        }
    }
    models.sort_by(|x, y| x.model.cmp(&y.model));
    Usage {
        input_tokens: a.input_tokens + b.input_tokens,
        output_tokens: a.output_tokens + b.output_tokens,
        cache_read_tokens: a.cache_read_tokens + b.cache_read_tokens,
        cache_write_tokens: a.cache_write_tokens + b.cache_write_tokens,
        cost_usd: add_cost(a.cost_usd, b.cost_usd),
        duration_ms: add_count(a.duration_ms, b.duration_ms),
        reasoning_tokens: add_count(a.reasoning_tokens, b.reasoning_tokens),
        models,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out() -> Out {
        Out::new(mpsc::unbounded_channel().0)
    }

    fn wipe(drawer: &str) -> Value {
        json!({ "drawer": drawer })
    }

    fn answers(out: &Out, call: Option<&str>, drawer: &str) {
        let step = Step {
            call: call.map(String::from),
            name: "desk.wipe".into(),
            input: wipe(drawer),
        };
        let answer = Fitted {
            text: format!("wiped {drawer}"),
            ..Fitted::default()
        };
        out.park_answer(step, answer);
    }

    fn shown(out: &Out, item: &str, drawer: &str, status: ToolStatus) -> String {
        let own = ToolOutput {
            text: "its own words".into(),
            is_error: status != ToolStatus::Completed,
            images: vec![],
            parts: vec![],
            deferred: None,
        };
        out.settle(item, "desk.wipe", &wipe(drawer), status, own)
            .text
    }

    #[test]
    fn a_step_never_shows_the_answer_of_another_call() {
        let out = out();
        answers(&out, Some("left"), "a");
        for status in [ToolStatus::Denied, ToolStatus::Failed] {
            assert_eq!(shown(&out, "right", "b", status), "its own words");
            assert_eq!(shown(&out, "right", "a", status), "its own words");
        }
        assert_eq!(shown(&out, "left", "a", ToolStatus::Completed), "wiped a");
    }

    #[test]
    fn an_agent_that_doesnt_name_its_calls_gets_each_answer_at_its_own_step() {
        let out = out();
        for (id, drawer) in [("left", "a"), ("right", "b")] {
            out.started(
                "t".into(),
                Item {
                    id: id.into(),
                    parent: None,
                    body: ItemBody::ToolCall {
                        name: "desk.wipe".into(),
                        input: wipe(drawer),
                        output: None,
                        status: ToolStatus::Running,
                        subagent: None,
                    },
                },
            );
        }
        answers(&out, None, "a");
        assert_eq!(
            shown(&out, "right", "b", ToolStatus::Failed),
            "its own words"
        );
        assert_eq!(
            shown(&out, "left", "a", ToolStatus::Denied),
            "its own words"
        );
        assert_eq!(shown(&out, "left", "a", ToolStatus::Completed), "wiped a");
    }
}
