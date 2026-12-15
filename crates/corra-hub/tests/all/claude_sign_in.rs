use std::time::Duration;

use corra_hub::calls::exec_call;
use corra_hub::db::NewMachine;
use corra_hub::hub::{HubRef, Outbound, hash_token, new_token};
use corra_proto::app::{AppCall, HubToApp};
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use serde_json::{Value, json};
use tokio::sync::mpsc;

async fn hub_with_a_machine(
    dir: &std::path::Path,
    claude: bool,
) -> (HubRef, MachineId, mpsc::UnboundedReceiver<HubMsg>) {
    let hub = corra_hub::build(corra_hub::Options {
        data: dir.to_path_buf(),
        public_url: "http://127.0.0.1:1".into(),
        dev_no_auth: true,
        storage: None,
    })
    .await
    .unwrap()
    .state
    .hub;
    let machine = hub
        .db()
        .insert_machine(NewMachine {
            name: "laptop".into(),
            provider: EXISTING_PROVIDER.into(),
            project: None,
            size: EXISTING_PROVIDER.into(),
            token_hash: hash_token(&new_token("cm")),
            provider_ref: None,
            status: MachineStatus::Connected,
            kind: None,
        })
        .await
        .unwrap();
    let info: MachineInfo = serde_json::from_value(json!({
        "hostname": "laptop", "os": "Linux", "cpus": 4, "memory_mb": 8192,
        "runner_version": "0.1.0", "home": "/home/me",
        "agents": if claude { json!([{ "kind": "claude", "version": "2.1.346" }]) } else { json!([]) },
    }))
    .unwrap();
    hub.db().set_machine_info(machine.id, &info).await.unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    hub.attach_runner(machine.id, tx, Default::default()).await;
    (hub, machine.id, rx)
}

async fn asked(rx: &mut mpsc::UnboundedReceiver<HubMsg>) -> (u64, RunnerRequest) {
    loop {
        match tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            Some(HubMsg::Request { id, body }) => return (id, body),
            Some(_) => continue,
            None => panic!("the hub dropped the runner"),
        }
    }
}

async fn state(hub: &HubRef) -> Value {
    exec_call(hub, AppCall::ClaudeAuth).await.unwrap()
}

#[tokio::test]
async fn the_sign_in_runs_on_an_awake_machine_and_keeps_its_token_as_the_subscription_token() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, machine, mut rx) = hub_with_a_machine(dir.path(), true).await;

    let mut apps = hub.subscribe();
    let started = exec_call(&hub, AppCall::ClaudeSignIn).await.unwrap();
    assert_eq!(started, json!({ "state": "starting", "machine": machine }));
    let (req, body) = asked(&mut rx).await;
    let RunnerRequest::ClaudeSetupToken { id } = body else {
        panic!("{body:?}")
    };
    hub.resolve_pending(
        machine,
        req,
        Ok(json!({ "url": "https://claude.ai/oauth/authorize?abc" })),
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Outbound::All(HubToApp::ClaudeAuth {
                auth: ClaudeSignIn::Waiting { .. },
            }) = &*apps.recv().await.unwrap()
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        state(&hub).await,
        json!({ "state": "waiting", "machine": machine, "url": "https://claude.ai/oauth/authorize?abc" })
    );

    let token = format!("sk-ant-oat01-{}", "x".repeat(80));
    let runner = {
        let hub = hub.clone();
        let token = token.clone();
        tokio::spawn(async move {
            let (req, body) = asked(&mut rx).await;
            let RunnerRequest::ClaudeSetupTokenCode { id: same, code } = body else {
                panic!("{body:?}")
            };
            assert_eq!(
                (same.as_str(), code.as_str()),
                (id.as_str(), "the-code#state")
            );
            hub.resolve_pending(machine, req, Ok(json!({ "token": token })));
        })
    };
    let done = exec_call(
        &hub,
        AppCall::ClaudeFinishSignIn {
            code: "  the-code#state \n".into(),
        },
    )
    .await
    .unwrap();
    runner.await.unwrap();
    assert_eq!(done, json!({ "state": "idle" }));
    assert_eq!(
        hub.secrets().get("claude.token").await.unwrap(),
        Some(token.clone())
    );
    assert!(!done.to_string().contains("sk-ant"));
}

#[tokio::test]
async fn without_a_machine_that_has_claude_it_says_so_and_cancelling_stops_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, _, _rx) = hub_with_a_machine(dir.path(), false).await;
    let none = exec_call(&hub, AppCall::ClaudeSignIn).await.unwrap();
    assert_eq!(none["state"], "idle");
    assert!(
        none["error"]
            .as_str()
            .unwrap()
            .starts_with("No machine can run the sign-in"),
        "{none}"
    );

    let dir = tempfile::tempdir().unwrap();
    let (hub, machine, mut rx) = hub_with_a_machine(dir.path(), true).await;
    exec_call(&hub, AppCall::ClaudeSignIn).await.unwrap();
    let (_, body) = asked(&mut rx).await;
    let RunnerRequest::ClaudeSetupToken { id } = body else {
        panic!("{body:?}")
    };
    let cancelled = exec_call(&hub, AppCall::ClaudeCancelSignIn).await.unwrap();
    assert_eq!(cancelled, json!({ "state": "idle" }));
    let (req, body) = asked(&mut rx).await;
    assert!(
        matches!(&body, RunnerRequest::ClaudeSetupTokenStop { id: stopped } if *stopped == id),
        "{body:?}"
    );
    hub.resolve_pending(machine, req, Ok(Value::Null));
    let late = exec_call(&hub, AppCall::ClaudeFinishSignIn { code: "c".into() }).await;
    assert!(late.is_err());
}

async fn waiting(
    hub: &HubRef,
    rx: &mut mpsc::UnboundedReceiver<HubMsg>,
    machine: MachineId,
) -> String {
    let (req, body) = asked(rx).await;
    let RunnerRequest::ClaudeSetupToken { id } = body else {
        panic!("{body:?}")
    };
    let mut apps = hub.subscribe();
    hub.resolve_pending(
        machine,
        req,
        Ok(json!({ "url": "https://claude.ai/oauth/authorize?x" })),
    );
    if state(hub).await["state"] != "waiting" {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !matches!(
                &*apps.recv().await.unwrap(),
                Outbound::All(HubToApp::ClaudeAuth {
                    auth: ClaudeSignIn::Waiting { .. }
                })
            ) {}
        })
        .await
        .unwrap();
    }
    id
}

#[tokio::test]
async fn the_app_dropping_its_socket_leaves_the_sign_in_waiting_for_its_code() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, machine, mut rx) = hub_with_a_machine(dir.path(), true).await;
    hub.app_joined("phone");
    corra_hub::calls::claude_call(&hub, AppCall::ClaudeSignIn, Some("phone".into()))
        .await
        .unwrap();
    waiting(&hub, &mut rx, machine).await;
    hub.app_left("phone");
    hub.app_joined("phone");
    assert_eq!(state(&hub).await["state"], "waiting");
    assert!(
        tokio::time::timeout(Duration::from_millis(300), asked(&mut rx))
            .await
            .is_err(),
        "nothing was stopped on the machine"
    );
}

#[tokio::test]
async fn a_token_that_arrives_after_a_cancel_is_not_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, machine, mut rx) = hub_with_a_machine(dir.path(), true).await;
    exec_call(&hub, AppCall::ClaudeSignIn).await.unwrap();
    waiting(&hub, &mut rx, machine).await;
    let finishing = {
        let hub = hub.clone();
        tokio::spawn(async move {
            exec_call(&hub, AppCall::ClaudeFinishSignIn { code: "c".into() }).await
        })
    };
    let (req, body) = asked(&mut rx).await;
    assert!(
        matches!(body, RunnerRequest::ClaudeSetupTokenCode { .. }),
        "{body:?}"
    );
    exec_call(&hub, AppCall::ClaudeCancelSignIn).await.unwrap();
    hub.resolve_pending(
        machine,
        req,
        Ok(json!({ "token": format!("sk-ant-oat01-{}", "x".repeat(80)) })),
    );
    finishing.await.unwrap().unwrap();
    assert_eq!(hub.secrets().get("claude.token").await.unwrap(), None);
    assert_eq!(state(&hub).await, json!({ "state": "idle" }));
}

#[tokio::test]
async fn two_starts_at_once_leave_one_sign_in_and_stop_the_other() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, machine, mut rx) = hub_with_a_machine(dir.path(), true).await;
    let mut apps = hub.subscribe();
    let (a, b) = tokio::join!(
        exec_call(&hub, AppCall::ClaudeSignIn),
        exec_call(&hub, AppCall::ClaudeSignIn)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(
        (a["state"].clone(), b["state"].clone()),
        (json!("starting"), json!("starting"))
    );
    let mut started: Vec<(u64, String)> = Vec::new();
    let mut stopped: Vec<String> = Vec::new();
    let survivor = loop {
        if let Some(gone) = stopped.first()
            && let Some(left) = started.iter().find(|(_, id)| id != gone)
        {
            break left.clone();
        }
        let (req, body) = asked(&mut rx).await;
        if let RunnerRequest::ClaudeSetupToken { id } = &body {
            started.push((req, id.clone()));
        } else if let RunnerRequest::ClaudeSetupTokenStop { id } = &body {
            stopped.push(id.clone());
        } else {
            panic!("{body:?}");
        }
    };
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    hub.resolve_pending(
        machine,
        survivor.0,
        Ok(json!({ "url": "https://claude.ai/oauth/authorize?x" })),
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while !matches!(
            &*apps.recv().await.unwrap(),
            Outbound::All(HubToApp::ClaudeAuth {
                auth: ClaudeSignIn::Waiting { .. }
            })
        ) {}
    })
    .await
    .expect("the sign-in that wasn't stopped is the one that goes on");
}
