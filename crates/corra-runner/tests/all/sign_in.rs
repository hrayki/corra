use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use corra_proto::AgentKind;
use corra_proto::reply::AgentSessions;
use corra_proto::runner::{AgentEnv, RunnerRequest};
use corra_runner::files::handle;

const FAKE_AGY: &str = r#"#!/bin/sh
if [ "$2" = "--login" ]; then
  printf 'Open this link in a browser to log in with Google:\n\n  https://example.test/sign-in?state=1\n\nThen paste the authorization code:\n'
  read -r code
  [ "$code" = "good-code" ] && exit 0
  echo "login failed: the code was refused." >&2
  exit 1
fi
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1}}\n' "$id" ;;
    *'"method":"authenticate"'*)
      if [ -n "$DISPLAY$WAYLAND_DISPLAY" ]; then
        touch "$FAKE_AGY_OPENED"
        sleep 600
      fi
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32603,"message":"No browser is available here"}}\n' "$id" ;;
    *)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"Authentication required"}}\n' "$id" ;;
  esac
done
"#;

async fn fake_agy(env: &mut crate::EnvGuard, dir: &Path) {
    let bin = dir.join("agy");
    std::fs::write(&bin, FAKE_AGY).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    env.set("CORRA_AGY_BIN", &bin);
    env.set("HOME", dir);
    env.set("DISPLAY", ":0");
    env.set("FAKE_AGY_OPENED", dir.join("opened"));
}

#[tokio::test]
async fn a_signed_out_antigravity_is_offered_a_sign_in_and_never_opens_a_browser() {
    let mut env = crate::EnvGuard::lock().await;
    let dir = tempfile::tempdir().unwrap();
    fake_agy(&mut env, dir.path()).await;
    let listed = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        handle(
            RunnerRequest::AgentSessions {
                agents: vec![AgentEnv {
                    agent: AgentKind::Antigravity,
                    launch: Default::default(),
                }],
            },
            "",
            "",
            "",
        ),
    )
    .await
    .expect("listing waited on a browser sign-in")
    .unwrap();
    let listed: AgentSessions = serde_json::from_value(listed).unwrap();
    assert!(listed.sessions.is_empty());
    assert_eq!(listed.missed.len(), 1);
    assert_eq!(listed.missed[0].agent, AgentKind::Antigravity);
    assert!(listed.missed[0].sign_in);
    assert!(!dir.path().join("opened").exists());
}

#[tokio::test]
async fn signing_in_from_the_hub_hands_the_code_to_the_agent_and_reports_a_refusal() {
    let mut env = crate::EnvGuard::lock().await;
    let dir = tempfile::tempdir().unwrap();
    fake_agy(&mut env, dir.path()).await;
    let start = |id: &str| RunnerRequest::AgentSignIn {
        id: id.into(),
        agent: AgentKind::Antigravity,
        launch: Default::default(),
    };
    let code = |id: &str, code: &str| RunnerRequest::AgentSignInCode {
        id: id.into(),
        code: code.into(),
    };

    let started = handle(start("one"), "", "", "").await.unwrap();
    assert_eq!(started["url"], "https://example.test/sign-in?state=1");
    handle(code("one", "good-code"), "", "", "").await.unwrap();

    handle(start("two"), "", "", "").await.unwrap();
    let refused = handle(code("two", "wrong"), "", "", "")
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("the code was refused"), "{refused}");

    let ended = handle(code("two", "good-code"), "", "", "")
        .await
        .unwrap_err()
        .to_string();
    assert!(ended.contains("has ended"), "{ended}");
}
