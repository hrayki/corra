use std::collections::HashSet;
use std::time::Duration;

use corra_hub::calls::exec_call;
use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, NewProject};
use corra_proto::runner::{HubMsg, RunnerMsg, RunnerRequest};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

pub(super) struct Rig {
    _dir: tempfile::TempDir,
    pub(super) hub: HubRef,
    pub(super) project: Project,
    pub(super) cloud: MachineId,
    pub(super) runner: mpsc::UnboundedReceiver<HubMsg>,
    pub(super) worker: Thread,
}

pub(super) async fn serve(dir: &std::path::Path) -> HubRef {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let built = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: url,
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap();
    let hub = built.state.hub.clone();
    tokio::spawn(async move { axum::serve(listener, built.router).await.unwrap() });
    hub
}

pub(super) async fn machine(
    hub: &HubRef,
    name: &str,
    provider: &str,
    project: Option<ProjectId>,
) -> Machine {
    hub.db()
        .insert_machine(NewMachine {
            name: name.into(),
            provider: provider.into(),
            project,
            size: "4x8".into(),
            disk_gb: None,
            token_hash: format!("hash-{name}"),
            provider_ref: Some(format!("ref-{name}")),
            status: MachineStatus::Connected,
            kind: (provider != EXISTING_PROVIDER).then(|| "vm".into()),
        })
        .await
        .unwrap()
}

pub(super) async fn thread(
    hub: &HubRef,
    project: ProjectId,
    machine: MachineId,
    title: &str,
) -> Thread {
    let t = Thread {
        id: new_id(),
        project,
        title: title.into(),
        agent: AgentKind::Claude,
        machine: Some(machine),
        session_id: Some(format!("session-{}", title.replace(' ', "-"))),
        cwd: "~".into(),
        settings: AgentSettings::default(),
        status: ThreadStatus::Idle,
        last_seq: 0,
        last_reply_seq: 0,
        seen_seq: 0,
        created_at: now_ms(),
        updated_at: now_ms(),
        pinned_at: None,
        settled_at: None,
        hidden_at: None,
        started_by: None,
        started_in: None,
        nested: false,
        worktree: None,
        rules: None,
    };
    hub.db().insert_thread(&t).await.unwrap();
    t
}

pub(super) async fn turn_starts(hub: &HubRef, thread: ThreadId, turn: &str) {
    let event = Event::TurnStarted {
        turn: turn.into(),
        input: vec![InputPart::Text { text: "go".into() }],
        settings: AgentSettings::default(),
        cause: None,
    };
    hub.append(thread, None, now_ms(), event).await.unwrap();
}

pub(super) async fn turn_ends(hub: &HubRef, thread: ThreadId, turn: &str) {
    let event = Event::TurnCompleted {
        turn: turn.into(),
        outcome: TurnOutcome::Completed,
        usage: None,
        error: None,
        anchor: Some(format!("after-{turn}")),
        resets_at: None,
        summary: None,
        session_lost: false,
    };
    hub.append(thread, None, now_ms(), event).await.unwrap();
}

pub(super) async fn turn_says(hub: &HubRef, thread: ThreadId, turn: &str, text: &str) {
    let event = Event::ItemCompleted {
        turn: turn.into(),
        item: Item {
            id: format!("{turn}-said"),
            parent: None,
            body: ItemBody::AgentMessage { text: text.into() },
        },
    };
    hub.append(thread, None, now_ms(), event).await.unwrap();
}

pub(super) async fn attach(hub: &HubRef, machine: MachineId) -> mpsc::UnboundedReceiver<HubMsg> {
    let (tx, rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine, tx, HashSet::new()).await;
    rx
}

pub(super) async fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let hub = serve(dir.path()).await;
    let project = hub
        .create_project(NewProject {
            name: "site".into(),
            repos: vec!["acme/site".into()],
            provider: Some("modal".into()),
            kind: Some("vm".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let cloud = machine(&hub, "cloud", "modal", Some(project.id)).await.id;
    let runner = attach(&hub, cloud).await;
    let worker = thread(&hub, project.id, cloud, "worker").await;
    turn_starts(&hub, worker.id, "t1").await;
    Rig {
        _dir: dir,
        hub,
        project,
        cloud,
        runner,
        worker,
    }
}

pub(super) async fn call(
    hub: &HubRef,
    t: &Thread,
    action: &str,
    input: Value,
) -> anyhow::Result<Value> {
    corra_hub::tools::call(hub, t.machine.unwrap(), t.id, "t1", action, input).await
}

pub(super) fn text_of(input: &[InputPart]) -> String {
    corra_hub::hub::input_text(input)
}

pub(super) fn answer(hub: &HubRef, machine: MachineId, msg: &HubMsg) {
    if let HubMsg::Request { id, body } = msg {
        let answer = if matches!(body, RunnerRequest::Title { .. }) {
            json!({ "title": "" })
        } else {
            json!({ "ok": true, "log": "" })
        };
        hub.resolve_pending(machine, *id, Ok(answer));
    }
}

pub(super) async fn told_at(
    hub: &HubRef,
    machine: MachineId,
    runner: &mut mpsc::UnboundedReceiver<HubMsg>,
) -> String {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), runner.recv())
            .await
            .expect("the runner heard nothing more")
            .unwrap();
        answer(hub, machine, &msg);
        if let HubMsg::Prompt {
            input, delivery, ..
        } = msg
        {
            hub.took(&delivery).await;
            return text_of(&input);
        }
    }
}

pub(super) async fn told(r: &mut Rig) -> String {
    told_at(&r.hub, r.cloud, &mut r.runner).await
}

pub(super) fn hello() -> RunnerMsg {
    RunnerMsg::Hello {
        protocol: PROTOCOL_VERSION,
        info: MachineInfo {
            runner_api: Some(RUNNER_API),
            ..Default::default()
        },
        threads: vec![],
        waiting: vec![],
        unsaved: vec![],
        fresh: false,
        copy: false,
        terms: vec![],
    }
}

pub(super) async fn user_says(hub: &HubRef, thread: ThreadId, text: &str) {
    let call = json!({
        "op": "send", "thread": thread, "input": [{ "type": "text", "text": text }]
    });
    exec_call(hub, serde_json::from_value(call).unwrap())
        .await
        .unwrap();
}

pub(super) async fn quiet_at(
    hub: &HubRef,
    machine: MachineId,
    runner: &mut mpsc::UnboundedReceiver<HubMsg>,
) -> Vec<String> {
    crate::all_quiet().await;
    let mut prompts = vec![];
    while let Ok(msg) = runner.try_recv() {
        answer(hub, machine, &msg);
        if let HubMsg::Prompt { input, .. } = &msg {
            prompts.push(text_of(input));
        } else if matches!(msg, HubMsg::Request { .. }) {
            crate::all_quiet().await;
        }
    }
    prompts
}

pub(super) async fn quiet(r: &mut Rig) -> Vec<String> {
    quiet_at(&r.hub, r.cloud, &mut r.runner).await
}
