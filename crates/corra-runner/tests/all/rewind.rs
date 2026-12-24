use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use corra_proto::app::{AppCall, HubToApp};
use corra_proto::*;

use super::linked::{
    LocalApp, abort_runner, open_copy, reaches_hub, rig, set_own_state, spawn_runner,
    subscribe_copy, thread_row, wait_until,
};

const ARG_CLAUDE: &str = r#"#!/usr/bin/env python3
import sys, json, uuid, os
with open(os.path.join(os.environ["HOME"], "claude-args.log"), "a") as f:
    f.write(json.dumps(sys.argv[1:]) + "\n")
if "--version" in sys.argv:
    print("2.1.330 (Claude Code)")
    sys.exit(0)
for line in sys.stdin:
    try:
        msg = json.loads(line)
    except Exception:
        continue
    if msg.get("type") != "user":
        continue
    turn = msg.get("uuid", str(uuid.uuid4()))
    sid = msg.get("session_id", "fake-session")
    print(json.dumps({"type":"assistant","uuid":str(uuid.uuid4()),"session_id":sid,"message":{"id":"msg_"+turn.replace("-",""),"role":"assistant","model":"claude-opus-5-5","content":[{"type":"text","text":"offline reply"}]}}), flush=True)
    print(json.dumps({"type":"result","subtype":"success","is_error":False,"result":"done","session_id":sid,"user_message_uuids":[turn],"num_turns":1,"total_cost_usd":0}), flush=True)
"#;

fn write_arg_logging_claude(env: &mut crate::EnvGuard, home: &Path) {
    let bin = home.join("arg-claude");
    std::fs::write(&bin, ARG_CLAUDE).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    env.set("CORRA_CLAUDE_BIN", &bin);
}

fn claude_args(home: &Path) -> Vec<Vec<String>> {
    std::fs::read_to_string(home.join("claude-args.log"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

async fn offline_turn(app: &mut LocalApp, thread: ThreadId) {
    let (sent, _) = app
        .call(AppCall::Send {
            thread,
            input: vec![InputPart::Text {
                text: "offline after rewind".into(),
            }],
            settings: None,
            queue: false,
            client_id: None,
        })
        .await;
    assert!(sent.is_ok(), "{sent:?}");
    loop {
        let msg = app.next().await;
        if let HubToApp::Events { thread: t, events } = msg
            && t == thread
            && events
                .iter()
                .any(|e| matches!(e.event, Event::TurnCompleted { .. }))
        {
            return;
        }
    }
}

#[tokio::test]
async fn an_offline_send_after_a_full_hub_rewind_starts_without_the_old_session() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    write_arg_logging_claude(&mut env, home.path());
    let rig = rig().await;
    let mut own = thread_row(rig.project, Some(rig.laptop), "full rewind");
    own.session_id = Some("old-session".into());
    rig.hub.db().insert_thread(&own).await.unwrap();
    for text in ["one", "two", "three"] {
        rig.hub
            .append(
                own.id,
                None,
                1,
                Event::Notice {
                    level: NoticeLevel::Info,
                    text: text.into(),
                },
            )
            .await
            .unwrap();
    }
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    wait_until("copy has the thread", || {
        let events = copy.events(own.id).ok()?;
        (events.len() == 3).then_some(())
    })
    .await;
    set_own_state(&data_dir, own.id, ThreadStatus::Idle, Some("old-session"));
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    app.wait_for(|m| reaches_hub(m) == Some(true)).await;
    rig.hub.db().delete_events_after(own.id, 2).await.unwrap();
    rig.hub
        .db()
        .modify_thread(own.id, |t| t.session_id.take().is_some())
        .await
        .unwrap();
    wait_until("copy sees the rewind", || {
        (copy.thread(own.id).ok().flatten()?.session_id.is_none()).then_some(())
    })
    .await;
    rig.gate.set(false);
    app.wait_for(|m| reaches_hub(m) == Some(false)).await;
    let _ = subscribe_copy(&mut app, own.id).await;
    offline_turn(&mut app, own.id).await;
    let logged = claude_args(home.path());
    assert!(
        logged
            .iter()
            .all(|args| !args.iter().any(|a| a == "--resume" || a == "old-session")),
        "the old session was resumed after the full rewind: {logged:?}"
    );
    abort_runner(runner).await;
}

#[tokio::test]
async fn an_offline_send_after_a_partial_hub_rewind_uses_the_resume_anchor() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    write_arg_logging_claude(&mut env, home.path());
    let rig = rig().await;
    let mut own = thread_row(rig.project, Some(rig.laptop), "partial rewind");
    own.session_id = Some("session-one".into());
    rig.hub.db().insert_thread(&own).await.unwrap();
    for text in ["one", "two", "three", "four"] {
        rig.hub
            .append(
                own.id,
                None,
                1,
                Event::Notice {
                    level: NoticeLevel::Info,
                    text: text.into(),
                },
            )
            .await
            .unwrap();
    }
    let data_dir = home.path().join("data");
    let sock = home.path().join("local.sock");
    let runner = spawn_runner(&rig, data_dir.clone(), sock.clone()).await;
    let copy = open_copy(&data_dir);
    wait_until("copy has the thread", || {
        let events = copy.events(own.id).ok()?;
        (events.len() == 4).then_some(())
    })
    .await;
    set_own_state(&data_dir, own.id, ThreadStatus::Idle, Some("session-one"));
    let mut app = LocalApp::connect(&sock).await;
    let _ = app.next().await;
    let (reply, _) = app
        .call(AppCall::UseHub {
            token: rig.app_token.clone(),
            catches_up: false,
        })
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    app.wait_for(|m| reaches_hub(m) == Some(true)).await;
    rig.hub.db().delete_events_after(own.id, 2).await.unwrap();
    rig.hub.set_resume_at(own.id, "msg-anchor").await.unwrap();
    wait_until("copy sees the rewind", || {
        (copy.thread(own.id).ok().flatten()?.last_seq == 2).then_some(())
    })
    .await;
    rig.gate.set(false);
    app.wait_for(|m| reaches_hub(m) == Some(false)).await;
    let _ = subscribe_copy(&mut app, own.id).await;
    offline_turn(&mut app, own.id).await;
    let logged = claude_args(home.path());
    let resumed = logged
        .iter()
        .find(|args| args.iter().any(|a| a == "--resume"))
        .expect("the thread resumed its session");
    let at = resumed.iter().position(|a| a == "--resume-session-at");
    assert!(
        at.is_some_and(|i| resumed.get(i + 1).map(String::as_str) == Some("msg-anchor")),
        "the resume anchor was ignored: {resumed:?}"
    );
    abort_runner(runner).await;
}
