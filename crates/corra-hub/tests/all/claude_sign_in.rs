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
