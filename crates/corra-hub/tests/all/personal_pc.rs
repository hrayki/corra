use std::collections::HashSet;
use std::time::Duration;

use corra_hub::hub::{HubRef, NewProject, RunnerConn};
use corra_hub::ws::exec_call;
use corra_proto::app::AppCall;
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use serde_json::Value;
use tokio::sync::mpsc;

fn connect_runner(hub: &HubRef, machine: MachineId) -> mpsc::UnboundedReceiver<HubMsg> {
    let (tx, rx) = mpsc::unbounded_channel();
    hub.db
        .set_machine_status(machine, MachineStatus::Connected)
        .unwrap();
    hub.runners.lock().unwrap().insert(
        machine,
        RunnerConn {
            tx,
            live: HashSet::new(),
            prepared: HashSet::new(),
            conn_id: 1,
            takes: true,
            prompt: true,
        },
    );
    rx
}

async fn next_msg(hub: &HubRef, rx: &mut mpsc::UnboundedReceiver<HubMsg>) -> HubMsg {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("timed out waiting for HubMsg")
            .expect("runner channel closed");
        if let HubMsg::Request {
            id,
            body: RunnerRequest::Title { .. },
        } = msg
        {
            if let Some((_, tx)) = hub.pending.lock().unwrap().remove(&id) {
                let _ = tx.send(Ok(serde_json::json!({ "title": "" })));
            }
            continue;
        }
        return msg;
    }
}

#[tokio::test]
async fn personal_pc_pairing_defaults_ad_hoc_folders_and_opt_in_toggles() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let built = corra_hub::build(corra_hub::Options {
        data: dir.path().to_path_buf(),
        public_url: base_url.clone(),
        dev_no_auth: true,
        checkpoints: corra_hub::db::Checkpoints::Sqlite,
    })
    .unwrap();
    let hub = built.state.hub.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, built.router).await;
    });

    hub.secrets.set("claude.token", "hub-oauth-secret").unwrap();

    let created = exec_call(
        &hub,
        AppCall::CreatePairingCode {
            name: Some("workstation".into()),
        },
    )
    .await
    .unwrap();
    let code = created["code"].as_str().unwrap().to_string();
    assert_eq!(code.len(), 8);
    assert_eq!(created["hub_url"], base_url);

    let client = reqwest::Client::new();
    let resp = client
        .post(format!("{base_url}/pair/machine"))
        .json(&serde_json::json!({ "code": format!("{}-{}", &code[..4], &code[4..]) }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let paired: Value = resp.json().await.unwrap();
    let machine_id: MachineId = paired["machine_id"].as_str().unwrap().parse().unwrap();
    let raw_token = paired["token"].as_str().unwrap().to_string();
    assert_eq!(paired["name"], "workstation");
    assert!(raw_token.starts_with("cm_"));
    assert!(hub.auth_machine_token(&raw_token).unwrap().is_some());

    let reuse = client
        .post(format!("{base_url}/pair/machine"))
        .json(&serde_json::json!({ "code": code }))
        .send()
        .await
        .unwrap();
    assert_eq!(reuse.status(), 401);

    let mut m = hub.db.machine(machine_id).unwrap().unwrap();
    hub.decorate_machine(&mut m);
    assert!(!m.use_hub_claude);
    assert!(!m.apply_kit);

    let mut rx = connect_runner(&hub, machine_id);

    let t1_val = exec_call(
        &hub,
        AppCall::CreateThread {
            project: None,
            agent: AgentKind::Claude,
            machine: Some(machine_id),
            cwd: Some("/home/alex/code/my-app".into()),
            settings: AgentSettings::default(),
            input: vec![InputPart::Text {
                text: "check tests".into(),
            }],
            fresh: None,
            max_hours: None,
        },
    )
    .await
    .unwrap();
    let t1: Thread = serde_json::from_value(t1_val).unwrap();
    assert_eq!(t1.cwd, "/home/alex/code/my-app");
    assert_eq!(t1.machine, Some(machine_id));
    assert!(hub.is_personal_project(t1.project));

    match next_msg(&hub, &mut rx).await {
        HubMsg::Prompt { spec, .. } => {
            assert_eq!(spec.thread, t1.id);
            assert_eq!(spec.cwd, "/home/alex/code/my-app");
            assert!(
                !spec
                    .agent_env
                    .iter()
                    .any(|(k, _)| k == "CLAUDE_CODE_OAUTH_TOKEN" || k == "ANTHROPIC_API_KEY"),
                "personal PC should not receive hub Claude credentials by default"
            );
        }
        other => panic!("expected Prompt without Prepare, got {other:?}"),
    }

    let t2_val = exec_call(
        &hub,
        AppCall::CreateThread {
            project: None,
            agent: AgentKind::Claude,
            machine: Some(machine_id),
            cwd: Some("/home/alex/scripts".into()),
            settings: AgentSettings::default(),
            input: vec![InputPart::Text {
                text: "clean up scripts".into(),
            }],
            fresh: None,
            max_hours: None,
        },
    )
    .await
    .unwrap();
    let t2: Thread = serde_json::from_value(t2_val).unwrap();
    assert_eq!(t2.project, t1.project);
    assert_eq!(t2.cwd, "/home/alex/scripts");
    match next_msg(&hub, &mut rx).await {
        HubMsg::Prompt { spec, .. } => assert_eq!(spec.cwd, "/home/alex/scripts"),
        other => panic!("expected Prompt for second folder, got {other:?}"),
    }

    exec_call(
        &hub,
        AppCall::UpdateMachine {
            machine: machine_id,
            name: None,
            use_hub_claude: Some(true),
            apply_kit: Some(true),
        },
    )
    .await
    .unwrap();
    let mut m_updated = hub.db.machine(machine_id).unwrap().unwrap();
    hub.decorate_machine(&mut m_updated);
    assert!(m_updated.use_hub_claude);
    assert!(m_updated.apply_kit);

    let t3_val = exec_call(
        &hub,
        AppCall::CreateThread {
            project: None,
            agent: AgentKind::Claude,
            machine: Some(machine_id),
            cwd: Some("/home/alex/code/other".into()),
            settings: AgentSettings::default(),
            input: vec![InputPart::Text {
                text: "use hub token now".into(),
            }],
            fresh: None,
            max_hours: None,
        },
    )
    .await
    .unwrap();
    let t3: Thread = serde_json::from_value(t3_val).unwrap();

    match next_msg(&hub, &mut rx).await {
        HubMsg::Request {
            id,
            body: RunnerRequest::Prepare { .. },
        } => {
            let (_, tx) = hub.pending.lock().unwrap().remove(&id).unwrap();
            let _ = tx.send(Ok(serde_json::json!({ "ok": true, "log": "" })));
        }
        other => panic!("expected Prepare after enabling apply_kit, got {other:?}"),
    }
    match next_msg(&hub, &mut rx).await {
        HubMsg::Prompt { spec, .. } => {
            assert_eq!(spec.thread, t3.id);
            assert!(
                spec.agent_env
                    .iter()
                    .any(|(k, v)| k == "CLAUDE_CODE_OAUTH_TOKEN" && v == "hub-oauth-secret"),
                "expected hub Claude token after opting in"
            );
        }
        other => panic!("expected Prompt after Prepare, got {other:?}"),
    }

    let cloud_p = hub
        .create_project(NewProject {
            name: "cloud-app".into(),
            provider: Some("modal".into()),
            ..Default::default()
        })
        .unwrap();
    let custom_cwd_err = exec_call(
        &hub,
        AppCall::CreateThread {
            project: Some(cloud_p.id),
            agent: AgentKind::Claude,
            machine: None,
            cwd: Some("/tmp/bad".into()),
            settings: AgentSettings::default(),
            input: vec![InputPart::Text { text: "hi".into() }],
            fresh: None,
            max_hours: None,
        },
    )
    .await
    .unwrap_err();
    assert!(custom_cwd_err.to_string().contains("paired computers"));
}
