use std::collections::{HashMap, HashSet};

use corra_proto::reply::History;
use corra_proto::*;

use crate::events::{EventHeader, EventSource};

pub const TAIL_MAX_EVENTS: i64 = 600;
pub const EARLIER_TURNS: i64 = 6;

const SLIM_OUTPUT_BYTES: usize = 256;
const SLIM_INPUT_BYTES: usize = 256;
const RUNNING_INPUT_BYTES: usize = 2048;
const SLIM_FIELD_BYTES: usize = 200;
const SUMMARY_INPUT_KEYS: &[&str] = &[
    "file_path",
    "path",
    "Path",
    "AbsolutePath",
    "TargetFile",
    "notebook_path",
    "command",
    "CommandLine",
    "pattern",
    "query",
    "Query",
    "description",
    "title",
    "url",
    "Url",
    "urls",
    "glob",
    "name",
    "subagent_type",
    "Role",
    "subject",
    "taskId",
    "status",
    "skill",
    "instructions",
    "prompt",
    "message",
    "id",
    "ref",
    "body",
    "text",
    "key",
    "env",
    "label",
    "project",
    "server",
    "reason",
    "ServerName",
    "Action",
    "changed",
];

fn keep_tool_verbatim(name: &str) -> bool {
    matches!(
        name,
        "Agent"
            | "Task"
            | "invoke_subagent"
            | "corra.threads_start"
            | "corra.files_download"
            | "corra.files_show"
            | "AskUserQuestion"
    )
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

pub fn changed(input: &serde_json::Value) -> Option<serde_json::Value> {
    let text = |v: &serde_json::Value, k: &str| v[k].as_str().map(String::from);
    let replaced = |v: &serde_json::Value| {
        let (before, after) = (text(v, "old_string"), text(v, "new_string"));
        (before.is_some() || after.is_some())
            .then(|| between(&before.unwrap_or_default(), &after.unwrap_or_default()))
    };
    let (files, counts) = if let Some(changes) = input["changes"].as_array() {
        let patched = |c| Some(patched(&text(c, "diff")?, c["kind"]["type"].as_str()));
        (changes.len(), changes.iter().filter_map(patched).collect())
    } else if let Some(edits) = input["edits"].as_array() {
        (1, edits.iter().filter_map(replaced).collect())
    } else {
        let wrote = || text(input, "content").map(|c| between("", &c));
        let counts: Vec<(usize, usize)> = replaced(input).or_else(wrote).into_iter().collect();
        (1, counts)
    };
    let (added, removed) = counts.into_iter().reduce(|a, b| (a.0 + b.0, a.1 + b.1))?;
    Some(serde_json::json!({ "files": files, "added": added, "removed": removed }))
}

fn lines_of(text: &str) -> Vec<&str> {
    match text.strip_suffix('\n').unwrap_or(text) {
        "" if text.is_empty() => vec![],
        whole => whole.split('\n').collect(),
    }
}

fn between(before: &str, after: &str) -> (usize, usize) {
    let (a, b) = (lines_of(before), lines_of(after));
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[start..], &b[start..]);
    let same = a.iter().rev().zip(b.iter().rev());
    let end = same.take_while(|(x, y)| x == y).count();
    (b.len() - end, a.len() - end)
}

fn patched(diff: &str, kind: Option<&str>) -> (usize, usize) {
    let lines = lines_of(diff);
    if !lines.iter().any(|l| l.starts_with("@@")) {
        return match kind {
            Some("add") => (lines.len(), 0),
            Some("delete") => (0, lines.len()),
            _ => (0, 0),
        };
    }
    let of = |sign: &str| {
        let head = format!("{} ", sign.repeat(3));
        let signed = lines.iter().filter(|l| l.starts_with(sign));
        signed.filter(|l| !l.starts_with(&head)).count()
    };
    (of("+"), of("-"))
}

fn slim_tool_input(input: &mut serde_json::Value, limit: usize) -> bool {
    let serialized_len = serde_json::to_string(input).map(|s| s.len()).unwrap_or(0);
    if serialized_len <= limit {
        return false;
    }
    let changed = changed(input);
    if let serde_json::Value::Object(map) = input {
        map.extend(changed.map(|c| ("changed".to_string(), c)));
        let mut slim = serde_json::Map::new();
        for &key in SUMMARY_INPUT_KEYS {
            if let Some(v) = map.get(key) {
                let kept = if let serde_json::Value::String(s) = v {
                    serde_json::Value::String(truncate_utf8(s, SLIM_FIELD_BYTES))
                } else {
                    v.clone()
                };
                slim.insert(key.to_string(), kept);
            }
        }
        *map = slim;
    } else {
        *input = serde_json::Value::Null;
    }
    true
}

fn mark_deferred(output: &mut Option<ToolOutput>) {
    match output {
        Some(out) => out.deferred = Some(true),
        None => {
            *output = Some(ToolOutput {
                text: String::new(),
                is_error: false,
                images: vec![],
                parts: vec![],
                deferred: Some(true),
            });
        }
    }
}

fn slim_tool_call(name: &str, input: &mut serde_json::Value, output: &mut Option<ToolOutput>) {
    if keep_tool_verbatim(name) {
        return;
    }
    let trimmed_input = slim_tool_input(input, SLIM_INPUT_BYTES);
    let heavy_output = output.as_ref().is_some_and(|o| {
        o.text.len() > SLIM_OUTPUT_BYTES || !o.images.is_empty() || !o.parts.is_empty()
    });
    if !trimmed_input && !heavy_output {
        return;
    }
    if heavy_output && let Some(out) = output {
        out.text.clear();
        out.images.clear();
        out.parts.clear();
    }
    mark_deferred(output);
}

fn stub_item_body(body: &mut ItemBody) {
    match body {
        ItemBody::ToolCall {
            name: _,
            input,
            output,
            status,
            subagent,
        } => {
            *input = serde_json::Value::Null;
            *output = None;
            *status = ToolStatus::Running;
            *subagent = None;
        }
        ItemBody::AgentMessage { text } | ItemBody::Reasoning { text } => text.clear(),
        ItemBody::Todos { todos } => todos.clear(),
        ItemBody::TaskResult {
            status: _,
            summary,
            text,
        } => {
            *summary = None;
            text.clear();
        }
        ItemBody::App { page } => page.input = serde_json::Value::Null,
        ItemBody::UserMessage { .. }
        | ItemBody::AgentInfo { .. }
        | ItemBody::Compaction { .. }
        | ItemBody::Download { .. }
        | ItemBody::Shown { .. } => {}
    }
}

pub fn tail_bounds(
    starts: &[i64],
    end_seq: i64,
    turns: usize,
    max_events: Option<i64>,
) -> (i64, bool) {
    if starts.is_empty() || turns == 0 {
        return (0, false);
    }
    if let Some(cap) = max_events {
        let mut keep = 1;
        while keep < starts.len() && keep < turns {
            if end_seq.saturating_sub(starts[keep]) + 1 > cap {
                return (starts[keep - 1], true);
            }
            keep += 1;
        }
        if starts.len() > keep {
            return (starts[keep - 1], true);
        }
        return (0, false);
    }
    match starts.get(turns) {
        Some(_) => (starts[turns - 1], true),
        None => (0, false),
    }
}

pub fn history_window<S: EventSource>(
    source: &S,
    thread: ThreadId,
    before: i64,
    turns: i64,
    max_events: Option<i64>,
) -> rusqlite::Result<History> {
    let starts = source.turn_starts_before(thread, before, turns + 1)?;
    let end_seq = if before == i64::MAX {
        source.thread_last_seq(thread)?
    } else {
        before.saturating_sub(1)
    };
    let (from, earlier) = tail_bounds(&starts, end_seq, turns.max(0) as usize, max_events);
    load_window(source, thread, from, before, earlier)
}

pub fn tail_window_if_needed<S: EventSource>(
    source: &S,
    thread: ThreadId,
    after: i64,
    last: i64,
    turns: i64,
) -> rusqlite::Result<Option<History>> {
    if after > 0 && after >= last {
        return Ok(None);
    }
    let starts = source.turn_starts_before(thread, i64::MAX, turns + 1)?;
    let (from, earlier) = tail_bounds(&starts, last, turns.max(0) as usize, Some(TAIL_MAX_EVENTS));
    if after > 0 && (!earlier || after >= from - 1) {
        return Ok(None);
    }
    Ok(Some(load_tail_window(
        source,
        thread,
        from,
        i64::MAX,
        earlier,
    )?))
}

fn load_window<S: EventSource>(
    source: &S,
    thread: ThreadId,
    from: i64,
    before: i64,
    earlier: bool,
) -> rusqlite::Result<History> {
    let mut events = source.events_between(thread, from, before)?;
    if earlier
        && before == i64::MAX
        && let Some(s) = source.last_of_kind_before(thread, "session", from)?
    {
        events.insert(0, s);
    }
    Ok(History {
        events,
        from_seq: from,
        earlier,
        folds: None,
    })
}

fn load_tail_window<S: EventSource>(
    source: &S,
    thread: ThreadId,
    from: i64,
    before: i64,
    earlier: bool,
) -> rusqlite::Result<History> {
    let Ok(headers) = source.event_headers_between(thread, from, before) else {
        return load_window(source, thread, from, before, earlier);
    };
    let plan = plan_folds(&headers, earlier);
    let mut events = if plan.hidden.is_empty() {
        source.events_between(thread, from, before)?
    } else {
        let seqs: Vec<i64> = headers
            .iter()
            .filter(|h| !plan.hidden.contains(&h.seq))
            .map(|h| h.seq)
            .collect();
        source.events_at_seqs(thread, &seqs)?
    };
    if earlier
        && before == i64::MAX
        && let Some(s) = source.last_of_kind_before(thread, "session", from)?
    {
        events.insert(0, s);
    }
    Ok(History {
        events,
        from_seq: from,
        earlier,
        folds: (!plan.folds.is_empty()).then_some(plan.folds),
    })
}

struct FoldPlan {
    hidden: HashSet<i64>,
    folds: Vec<FoldBlock>,
}

#[derive(Clone)]
enum PlanKind {
    Item {
        id: String,
        parent: Option<String>,
        ty: String,
        name: Option<String>,
        done: bool,
    },
    Request {
        id: String,
        resolved: bool,
    },
    Notice {
        level: Option<String>,
        text: Option<String>,
    },
    Compacted,
}

struct PlanEntry {
    kind: PlanKind,
    seqs: Vec<i64>,
}

struct PlanTurn {
    id: String,
    input_nonempty: bool,
    entries: Vec<PlanEntry>,
    done: bool,
}

fn find_turn(turns: &[PlanTurn], id: &str) -> Option<usize> {
    turns.iter().rposition(|t| t.id == id)
}

fn ensure_turn(turns: &mut Vec<PlanTurn>, id: &str) -> usize {
    if let Some(i) = find_turn(turns, id) {
        return i;
    }
    turns.push(PlanTurn {
        id: id.to_string(),
        input_nonempty: false,
        entries: Vec::new(),
        done: false,
    });
    turns.len() - 1
}

fn turn_of(turns: &mut Vec<PlanTurn>, id: &str, partial: bool) -> Option<usize> {
    if partial {
        find_turn(turns, id)
    } else {
        Some(ensure_turn(turns, id))
    }
}

fn apply_started(turns: &mut Vec<PlanTurn>, h: &EventHeader) {
    if let Some(turn) = h.turn.as_deref() {
        let i = ensure_turn(turns, turn);
        turns[i].input_nonempty = h.input_nonempty;
    }
}

fn add_item(turns: &mut [PlanTurn], ti: usize, h: &EventHeader, id: &str, ty: String, done: bool) {
    turns[ti].entries.push(PlanEntry {
        kind: PlanKind::Item {
            id: id.to_string(),
            parent: h.parent.clone(),
            ty,
            name: h.name.clone(),
            done,
        },
        seqs: vec![h.seq],
    });
}

fn update_item(
    turns: &mut [PlanTurn],
    ti: usize,
    pos: usize,
    h: &EventHeader,
    ty: String,
    done: bool,
) {
    if let PlanKind::Item {
        ty: ety,
        name,
        done: edone,
        ..
    } = &mut turns[ti].entries[pos].kind
    {
        *ety = ty;
        *name = h.name.clone();
        *edone = done;
    }
    if !turns[ti].entries[pos].seqs.contains(&h.seq) {
        turns[ti].entries[pos].seqs.push(h.seq);
    }
    let thought = matches!(
        &turns[ti].entries[pos].kind,
        PlanKind::Item { ty, .. } if ty == "agent_message" || ty == "reasoning"
    );
    if done && thought {
        let entry = turns[ti].entries.remove(pos);
        turns[ti].entries.push(entry);
    }
}

fn apply_item(turns: &mut Vec<PlanTurn>, h: &EventHeader, partial: bool) {
    let (Some(turn), Some(id)) = (h.turn.as_deref(), h.item_id.as_ref()) else {
        return;
    };
    let Some(ti) = turn_of(turns, turn, partial) else {
        return;
    };
    let ty = h.item_type.clone().unwrap_or_default();
    if ty == "user_message" && id == &format!("{turn}:input") && turns[ti].input_nonempty {
        return;
    }
    let done = h.kind == "item_completed";
    let existing = turns[ti]
        .entries
        .iter()
        .rposition(|e| matches!(&e.kind, PlanKind::Item { id: x, .. } if x == id));
    if let Some(pos) = existing {
        update_item(turns, ti, pos, h, ty, done);
    } else {
        add_item(turns, ti, h, id, ty, done);
    }
}

fn apply_request(turns: &mut Vec<PlanTurn>, h: &EventHeader, partial: bool) {
    let (Some(turn), Some(id)) = (h.turn.as_deref(), h.request_id.as_ref()) else {
        return;
    };
    if let Some(ti) = turn_of(turns, turn, partial) {
        turns[ti].entries.push(PlanEntry {
            kind: PlanKind::Request {
                id: id.clone(),
                resolved: false,
            },
            seqs: vec![h.seq],
        });
    }
}

fn resolve_request(turns: &mut [PlanTurn], h: &EventHeader) {
    let Some(id) = h.request_id.as_deref() else {
        return;
    };
    'turns: for t in turns.iter_mut().rev() {
        for e in t.entries.iter_mut() {
            if let PlanKind::Request {
                id: rid, resolved, ..
            } = &mut e.kind
                && rid == id
            {
                *resolved = true;
                break 'turns;
            }
        }
    }
}

fn apply_header(turns: &mut Vec<PlanTurn>, h: &EventHeader, partial: bool) {
    match h.kind.as_str() {
        "turn_started" => apply_started(turns, h),
        "item_started" | "item_completed" => apply_item(turns, h, partial),
        "request" => apply_request(turns, h, partial),
        "request_resolved" => resolve_request(turns, h),
        "turn_completed" => {
            if let Some(turn) = h.turn.as_deref()
                && let Some(ti) = turn_of(turns, turn, partial)
            {
                turns[ti].done = true;
            }
        }
        "notice" => {
            if let Some(t) = turns.last_mut()
                && !t.done
            {
                let same = matches!(
                    t.entries.last().map(|e| &e.kind),
                    Some(PlanKind::Notice { level, text })
                        if *level == h.notice_level && *text == h.notice_text
                );
                if !same {
                    t.entries.push(PlanEntry {
                        kind: PlanKind::Notice {
                            level: h.notice_level.clone(),
                            text: h.notice_text.clone(),
                        },
                        seqs: vec![h.seq],
                    });
                }
            }
        }
        "compacted" => {
            if let Some(t) = turns.last_mut() {
                t.entries.push(PlanEntry {
                    kind: PlanKind::Compacted,
                    seqs: vec![h.seq],
                });
            }
        }
        _ => {}
    }
}

fn simulate(headers: &[EventHeader], partial: bool) -> Vec<PlanTurn> {
    let mut turns: Vec<PlanTurn> = Vec::new();
    for h in headers {
        apply_header(&mut turns, h, partial);
    }
    turns
}

fn is_top(e: &PlanEntry) -> bool {
    match &e.kind {
        PlanKind::Item { parent, .. } => parent.is_none(),
        PlanKind::Request { .. } | PlanKind::Notice { .. } | PlanKind::Compacted => true,
    }
}

fn is_work(e: &PlanEntry) -> bool {
    match &e.kind {
        PlanKind::Item { ty, .. } => ty == "tool_call" || ty == "reasoning" || ty == "todos",
        PlanKind::Request { resolved, .. } => *resolved,
        PlanKind::Notice { .. } | PlanKind::Compacted => false,
    }
}

struct Run {
    anchor: usize,
    work: Vec<usize>,
}

fn is_thought(e: &PlanEntry) -> bool {
    matches!(&e.kind, PlanKind::Item { ty, .. } if ty == "reasoning")
}

fn splits(e: &PlanEntry) -> bool {
    match &e.kind {
        PlanKind::Item { ty, .. } => ty == "user_message" || ty == "compaction",
        PlanKind::Compacted => true,
        PlanKind::Request { .. } | PlanKind::Notice { .. } => false,
    }
}

fn completed_runs(entries: &[PlanEntry], top: &[usize]) -> Vec<Run> {
    let mut work: Vec<bool> = top.iter().map(|&ei| is_work(&entries[ei])).collect();
    for i in (0..top.len().saturating_sub(1)).rev() {
        work[i] |= matches!(entries[top[i]].kind, PlanKind::Notice { .. }) && work[i + 1];
    }
    let mut runs: Vec<Run> = Vec::new();
    let mut first = 0;
    let mut from = 0;
    for pos in 0..=top.len() {
        if pos < top.len() && work[pos] {
            match runs[first..].last_mut() {
                Some(run) if pos > from && work[pos - 1] => run.work.push(top[pos]),
                _ => runs.push(Run {
                    anchor: pos,
                    work: vec![top[pos]],
                }),
            }
            continue;
        }
        if pos < top.len() && !splits(&entries[top[pos]]) {
            continue;
        }
        let trails = pos > from
            && work[pos - 1]
            && runs[first..].last().is_some_and(|r| {
                r.anchor > from && r.work.iter().all(|&ei| is_thought(&entries[ei]))
            });
        if trails && let Some(mut thoughts) = runs.pop() {
            match runs[first..].last_mut() {
                Some(run) => run.work.append(&mut thoughts.work),
                None => {
                    thoughts.anchor = from;
                    runs.push(thoughts);
                }
            }
        }
        first = runs.len();
        from = pos + 1;
    }
    runs
}

fn count_steps(entries: &[PlanEntry], work: &[usize]) -> u32 {
    let mut children: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, e) in entries.iter().enumerate() {
        if let PlanKind::Item {
            parent: Some(parent),
            ..
        } = &e.kind
        {
            children.entry(parent.as_str()).or_default().push(i);
        }
    }
    let mut visited: HashSet<usize> = HashSet::new();
    let mut count = 0_u32;
    fn walk(
        entries: &[PlanEntry],
        children: &HashMap<&str, Vec<usize>>,
        indices: &[usize],
        visited: &mut HashSet<usize>,
        count: &mut u32,
    ) {
        for &i in indices {
            if !visited.insert(i) {
                continue;
            }
            if let PlanKind::Item { ty, id, .. } = &entries[i].kind {
                if ty == "tool_call" {
                    *count += 1;
                }
                if let Some(kids) = children.get(id.as_str()) {
                    walk(entries, children, kids, visited, count);
                }
            }
        }
    }
    walk(entries, &children, work, &mut visited, &mut count);
    count
}

fn tools_used(entries: &[PlanEntry], work: &[usize]) -> Vec<String> {
    let mut tools: Vec<String> = Vec::new();
    for &i in work {
        if let PlanKind::Item {
            ty,
            name: Some(name),
            ..
        } = &entries[i].kind
            && ty == "tool_call"
            && !tools.contains(name)
        {
            tools.push(name.clone());
        }
    }
    tools
}

fn coalesce_ranges(mut seqs: Vec<i64>) -> Vec<FoldRange> {
    seqs.sort_unstable();
    seqs.dedup();
    let mut out: Vec<FoldRange> = Vec::new();
    for seq in seqs {
        match out.last_mut() {
            Some(last) if seq == last.to_seq + 1 => last.to_seq = seq,
            _ => out.push(FoldRange {
                from_seq: seq,
                to_seq: seq,
            }),
        }
    }
    out
}

struct PendingFold {
    anchor: usize,
    steps: u32,
    tools: Vec<String>,
    hidden: Vec<i64>,
}

fn turn_parents(entries: &[PlanEntry]) -> HashMap<String, Option<String>> {
    let mut parents: HashMap<String, Option<String>> = HashMap::new();
    for e in entries {
        if let PlanKind::Item { id, parent, .. } = &e.kind {
            parents.entry(id.clone()).or_insert_with(|| parent.clone());
        }
    }
    parents
}

fn under_hidden(
    id: &str,
    roots: &HashSet<String>,
    parents: &HashMap<String, Option<String>>,
) -> bool {
    let mut cur = id.to_string();
    for _ in 0..=parents.len() {
        if roots.contains(&cur) {
            return true;
        }
        match parents.get(&cur).and_then(|p| p.as_ref()) {
            Some(p) => cur = p.clone(),
            None => return false,
        }
    }
    false
}

fn run_is_lifted(entries: &[PlanEntry], work: &[usize]) -> bool {
    work.iter().any(|&ei| match &entries[ei].kind {
        PlanKind::Item { ty, name, .. } => {
            matches!(ty.as_str(), "download" | "app")
                || (ty == "tool_call" && name.as_deref() == Some("corra.threads_start"))
        }
        PlanKind::Request { .. } | PlanKind::Notice { .. } | PlanKind::Compacted => false,
    })
}

fn run_hidden_seqs(
    entries: &[PlanEntry],
    work: &[usize],
    parents: &HashMap<String, Option<String>>,
) -> Vec<i64> {
    let mut roots: HashSet<String> = HashSet::new();
    let mut direct: HashSet<i64> = HashSet::new();
    for &ei in work {
        match &entries[ei].kind {
            PlanKind::Item { id, .. } => {
                roots.insert(id.clone());
            }
            PlanKind::Notice { .. } => {
                direct.extend(entries[ei].seqs.iter().copied());
            }
            PlanKind::Request { .. } | PlanKind::Compacted => {}
        }
    }
    if roots.is_empty() && direct.is_empty() {
        return vec![];
    }
    let mut seqs: Vec<i64> = Vec::new();
    for e in entries {
        match &e.kind {
            PlanKind::Item { id, .. } => {
                if under_hidden(id, &roots, parents) {
                    seqs.extend(e.seqs.iter().copied());
                }
            }
            PlanKind::Notice { .. } => {
                if e.seqs.iter().any(|s| direct.contains(s)) {
                    seqs.extend(e.seqs.iter().copied());
                }
            }
            PlanKind::Request { .. } | PlanKind::Compacted => {}
        }
    }
    seqs.extend(direct);
    seqs.sort_unstable();
    seqs.dedup();
    seqs
}

fn last_seq_is_hidden(seqs: &[i64], last_seq: Option<i64>) -> bool {
    last_seq.is_some_and(|last| seqs.binary_search(&last).is_ok())
}

fn completed_pending(
    entries: &[PlanEntry],
    top: &[usize],
    parents: &HashMap<String, Option<String>>,
    last_seq: Option<i64>,
) -> Vec<PendingFold> {
    let mut pending = Vec::new();
    for run in completed_runs(entries, top) {
        if run_is_lifted(entries, &run.work) {
            continue;
        }
        let hidden = run_hidden_seqs(entries, &run.work, parents);
        if hidden.is_empty() || last_seq_is_hidden(&hidden, last_seq) {
            continue;
        }
        pending.push(PendingFold {
            anchor: run.anchor,
            steps: count_steps(entries, &run.work),
            tools: tools_used(entries, &run.work),
            hidden,
        });
    }
    pending
}

fn work_runs(entries: &[PlanEntry], top: &[usize]) -> Vec<(bool, Vec<usize>)> {
    let mut runs: Vec<(bool, Vec<usize>)> = Vec::new();
    for &ei in top {
        if is_work(&entries[ei]) {
            match runs.last_mut() {
                Some((true, run)) => run.push(ei),
                _ => runs.push((true, vec![ei])),
            }
        } else {
            runs.push((false, vec![ei]));
        }
    }
    runs
}

fn running_fold(
    entries: &[PlanEntry],
    folded: &[usize],
    has_children: &HashSet<String>,
    last_seq: Option<i64>,
) -> Option<(u32, Vec<i64>)> {
    let mut steps = 0_u32;
    let mut seqs: Vec<i64> = Vec::new();
    for &ei in folded {
        let PlanKind::Item {
            id, ty, name, done, ..
        } = &entries[ei].kind
        else {
            return None;
        };
        if !*done
            || has_children.contains(id)
            || matches!(ty.as_str(), "download" | "app")
            || (ty == "tool_call"
                && name.as_deref().is_some_and(|n| {
                    matches!(
                        n,
                        "Agent" | "Task" | "invoke_subagent" | "subagent" | "corra.threads_start"
                    )
                }))
        {
            return None;
        }
        if ty == "tool_call" {
            steps += 1;
        }
        seqs.extend(entries[ei].seqs.iter().copied());
    }
    seqs.sort_unstable();
    seqs.dedup();
    if seqs.is_empty() || last_seq_is_hidden(&seqs, last_seq) {
        return None;
    }
    Some((steps, seqs))
}

fn running_pending(
    entries: &[PlanEntry],
    top: &[usize],
    top_pos: &HashMap<usize, usize>,
    last_seq: Option<i64>,
) -> Vec<PendingFold> {
    let mut has_children: HashSet<String> = HashSet::new();
    for e in entries {
        if let PlanKind::Item {
            parent: Some(parent),
            ..
        } = &e.kind
        {
            has_children.insert(parent.clone());
        }
    }
    let runs = work_runs(entries, top);
    let run_count = runs.len();
    let mut pending = Vec::new();
    for (ri, (is_run, run)) in runs.iter().enumerate() {
        if !*is_run {
            continue;
        }
        let current = ri + 1 == run_count;
        let folded = if current {
            &run[..run.len().saturating_sub(1)]
        } else {
            run.as_slice()
        };
        if folded.is_empty() {
            continue;
        }
        let Some((steps, hidden)) = running_fold(entries, folded, &has_children, last_seq) else {
            continue;
        };
        let anchor = top_pos.get(&folded[0]).copied().unwrap_or(0);
        pending.push(PendingFold {
            anchor,
            steps,
            tools: tools_used(entries, folded),
            hidden,
        });
    }
    pending
}

fn plan_folds(headers: &[EventHeader], partial: bool) -> FoldPlan {
    let turns = simulate(headers, partial);
    let last_seq = headers.last().map(|h| h.seq);
    let mut hidden: HashSet<i64> = HashSet::new();
    let mut folds: Vec<FoldBlock> = Vec::new();
    for turn in &turns {
        let entries = &turn.entries;
        let top: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| is_top(e).then_some(i))
            .collect();
        let mut top_pos: HashMap<usize, usize> = HashMap::new();
        for (pos, &ei) in top.iter().enumerate() {
            top_pos.insert(ei, pos);
        }
        let parents = turn_parents(entries);
        let pending = if turn.done {
            completed_pending(entries, &top, &parents, last_seq)
        } else {
            running_pending(entries, &top, &top_pos, last_seq)
        };
        let pending_hidden: HashSet<i64> = pending
            .iter()
            .flat_map(|p| p.hidden.iter().copied())
            .collect();
        let hidden_top: Vec<bool> = top
            .iter()
            .map(|&ei| {
                let e = &entries[ei];
                match &e.kind {
                    PlanKind::Request { .. } | PlanKind::Compacted => false,
                    PlanKind::Item { .. } | PlanKind::Notice { .. } => {
                        e.seqs.iter().any(|s| pending_hidden.contains(s))
                    }
                }
            })
            .collect();
        for p in pending {
            let at = (0..p.anchor.min(top.len()))
                .filter(|&pos| !hidden_top[pos])
                .count() as u32;
            let ranges = coalesce_ranges(p.hidden.clone());
            hidden.extend(p.hidden);
            folds.push(FoldBlock {
                turn: turn.id.clone(),
                at,
                steps: p.steps,
                tools: p.tools,
                ranges,
            });
        }
    }
    FoldPlan { hidden, folds }
}

pub fn fold_events<S: EventSource>(
    source: &S,
    thread: ThreadId,
    ranges: &[FoldRange],
) -> rusqlite::Result<Vec<StoredEvent>> {
    let mut out: Vec<StoredEvent> = Vec::new();
    for range in ranges {
        out.extend(source.events_between(
            thread,
            range.from_seq,
            range.to_seq.saturating_add(1),
        )?);
    }
    out.sort_by_key(|e| e.seq);
    out.dedup_by_key(|e| e.seq);
    Ok(out)
}

pub fn earlier<S: EventSource>(
    source: &S,
    thread: ThreadId,
    before: i64,
    to_seq: Option<i64>,
) -> rusqlite::Result<History> {
    let (turns, cap) = match to_seq {
        Some(to) => (
            EARLIER_TURNS.max(crate::find::turns_down_to(source, thread, before, to)?),
            None,
        ),
        None => (EARLIER_TURNS, Some(TAIL_MAX_EVENTS)),
    };
    let mut h = history_window(source, thread, before, turns, cap)?;
    slim_events(&mut h.events);
    Ok(h)
}

pub fn slim_events(events: &mut [StoredEvent]) {
    let completed: HashMap<String, i64> = events
        .iter()
        .filter_map(|ev| {
            if let Event::ItemCompleted { item, .. } = &ev.event {
                Some((item.id.clone(), ev.seq))
            } else {
                None
            }
        })
        .collect();
    for ev in events.iter_mut() {
        if let Event::ItemStarted { item, .. } = &mut ev.event {
            if completed.get(&item.id).is_some_and(|at| *at > ev.seq) {
                stub_item_body(&mut item.body);
            } else if let ItemBody::ToolCall {
                name,
                input,
                output,
                ..
            } = &mut item.body
                && !keep_tool_verbatim(name)
                && slim_tool_input(input, RUNNING_INPUT_BYTES)
            {
                mark_deferred(output);
            }
        } else if let Event::ItemCompleted { item, .. } = &mut ev.event
            && let ItemBody::ToolCall {
                name,
                input,
                output,
                ..
            } = &mut item.body
        {
            slim_tool_call(name, input, output);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::MemorySource;
    use serde_json::json;

    fn stored(seq: i64, value: serde_json::Value) -> StoredEvent {
        StoredEvent {
            seq,
            ts: seq,
            event: serde_json::from_value(value).unwrap(),
        }
    }

    #[test]
    fn an_edit_too_long_to_send_keeps_the_line_counts_the_app_would_show() {
        let cases = include_str!("../testdata/changed.json");
        let cases: Vec<serde_json::Value> = serde_json::from_str(cases).unwrap();
        assert!(cases.len() > 5);
        for c in cases {
            let mut input = c["input"].clone();
            slim_tool_input(&mut input, 0);
            let shown = [&input["changed"]["added"], &input["changed"]["removed"]];
            assert_eq!(shown, [&c["added"], &c["removed"]], "{}", c["says"]);
        }
    }

    fn turn_began() -> Vec<StoredEvent> {
        vec![
            stored(
                1,
                json!({ "kind": "session", "session_id": "s", "cwd": "~", "tools": [], "slash_commands": [], "models": [], "efforts": [], "modes": [] }),
            ),
            stored(
                2,
                json!({ "kind": "turn_started", "turn": "t1", "settings": {}, "input": [{ "type": "text", "text": "go" }] }),
            ),
        ]
    }

    #[test]
    fn what_the_agent_wrote_between_its_steps_never_folds() {
        let tool = |seq: i64, id: &str| {
            stored(
                seq,
                json!({ "kind": "item_completed", "turn": "t1", "item": { "id": id, "type": "tool_call", "name": "Bash", "input": { "command": "ls" }, "output": { "text": "src", "is_error": false }, "status": "completed" } }),
            )
        };
        let says = |seq: i64, id: &str| {
            stored(
                seq,
                json!({ "kind": "item_completed", "turn": "t1", "item": { "id": id, "type": "agent_message", "text": id } }),
            )
        };
        let mut events = turn_began();
        events.extend([
            tool(3, "a"),
            tool(4, "b"),
            says(5, "finding"),
            tool(6, "c"),
            stored(
                7,
                json!({ "kind": "notice", "level": "info", "text": "Retrying" }),
            ),
            tool(8, "d"),
            says(9, "answer"),
            tool(10, "e"),
            stored(
                11,
                json!({ "kind": "turn_completed", "turn": "t1", "outcome": "completed" }),
            ),
        ]);
        let source = MemorySource::new(events, 11);
        let window = tail_window_if_needed(&source, new_id(), 0, 11, 4)
            .unwrap()
            .unwrap();
        assert_eq!(
            window.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![1, 2, 5, 9, 11]
        );
        assert_eq!(
            window
                .folds
                .unwrap()
                .iter()
                .map(|f| (f.at, f.steps))
                .collect::<Vec<_>>(),
            vec![(0, 2), (1, 2), (2, 1)]
        );
    }

    #[test]
    fn mid_turn_messages_and_trailing_thoughts_keep_their_fold_positions() {
        let mut events = turn_began();
        events.extend([
            stored(
                3,
                json!({ "kind": "item_started", "turn": "t1", "item": { "id": "a", "type": "tool_call", "name": "Bash", "input": { "command": "ls" }, "status": "running" } }),
            ),
            stored(
                4,
                json!({ "kind": "item_completed", "turn": "t1", "item": { "id": "a", "type": "tool_call", "name": "Bash", "input": { "command": "ls" }, "output": { "text": "src", "is_error": false }, "status": "completed" } }),
            ),
            stored(
                5,
                json!({ "kind": "item_completed", "turn": "t1", "item": { "id": "other:input", "type": "user_message", "content": [{ "type": "text", "text": "wait" }] } }),
            ),
            stored(
                6,
                json!({ "kind": "item_started", "turn": "t1", "item": { "id": "b", "type": "tool_call", "name": "Read", "input": { "file_path": "a.rs" }, "status": "running" } }),
            ),
            stored(
                7,
                json!({ "kind": "item_completed", "turn": "t1", "item": { "id": "b", "type": "tool_call", "name": "Read", "input": { "file_path": "a.rs" }, "output": { "text": "x", "is_error": false }, "status": "completed" } }),
            ),
            stored(
                8,
                json!({ "kind": "item_completed", "turn": "t1", "item": { "id": "answer", "type": "agent_message", "text": "Done." } }),
            ),
            stored(
                9,
                json!({ "kind": "item_completed", "turn": "t1", "item": { "id": "thought", "type": "reasoning", "text": "hmm" } }),
            ),
            stored(
                10,
                json!({ "kind": "turn_completed", "turn": "t1", "outcome": "completed" }),
            ),
        ]);
        let source = MemorySource::new(events, 10);
        let id = new_id();
        let window = tail_window_if_needed(&source, id, 0, 10, 4)
            .unwrap()
            .unwrap();
        let folds = window.folds.expect("both groups should fold");
        assert_eq!(folds.len(), 2);
        assert_eq!(
            folds.iter().map(|f| (f.at, f.steps)).collect::<Vec<_>>(),
            vec![(0, 1), (1, 1)]
        );
        assert_eq!(
            window.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![1, 2, 5, 8, 10]
        );
        let ranges: Vec<FoldRange> = folds.into_iter().flat_map(|f| f.ranges).collect();
        let fetched = fold_events(&source, id, &ranges).unwrap();
        assert_eq!(
            fetched.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![3, 4, 6, 7, 9]
        );
    }
}
