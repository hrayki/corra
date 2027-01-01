use std::os::unix::fs::PermissionsExt;

use corra_runner::files::handle;
use serde_json::{Value, json};

const FAKE_AGENT: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "1.0.0"
  exit 0
fi
echo "$@ DISABLE_TELEMETRY=$DISABLE_TELEMETRY DISABLE_ERROR_REPORTING=$DISABLE_ERROR_REPORTING GROK_TELEMETRY_ENABLED=$GROK_TELEMETRY_ENABLED" >> "$FAKE_AGENT_LOG"
exit 1
"#;

fn asks(agent: &str, telemetry: bool) -> Vec<Value> {
    let launch = json!({ "agent": agent, "env": [], "telemetry": telemetry });
    let with = |more: Value| {
        let mut v = launch.clone();
        v.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        v
    };
    let mut asks = vec![with(json!({ "op": "agent_models" }))];
    if agent != "grok" {
        asks.push(with(json!({ "op": "title", "prompt": "Name this" })));
    }
    if agent != "claude" {
        asks.push(json!({ "op": "agent_sessions", "agents": [launch] }));
    }
    if agent == "antigravity" {
        asks.push(with(json!({ "op": "agent_sign_in", "id": "one" })));
    }
    asks
}

#[tokio::test]
async fn an_agents_short_runs_follow_the_telemetry_setting() {
    let mut env = crate::EnvGuard::lock().await;
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("agent");
    std::fs::write(&bin, FAKE_AGENT).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let log = dir.path().join("log");
    env.set("HOME", dir.path());
    for key in [
        "CORRA_CHATGPT_AUTH",
        "CODEX_ACCESS_TOKEN",
        "OPENAI_API_KEY",
        "CORRA_GROK_AUTH",
    ] {
        env.unset(key);
    }
    env.set("FAKE_AGENT_LOG", &log);
    env.set("DISABLE_TELEMETRY", "");
    env.set("DISABLE_ERROR_REPORTING", "");
    env.set("GROK_TELEMETRY_ENABLED", "");
    for (agent, var, off) in [
        (
            "claude",
            "CORRA_CLAUDE_BIN",
            "DISABLE_TELEMETRY=1 DISABLE_ERROR_REPORTING=1",
        ),
        (
            "codex",
            "CORRA_CODEX_BIN",
            "-c analytics.enabled=false -c feedback.enabled=false -c otel.metrics_exporter=\"none\"",
        ),
        ("antigravity", "CORRA_AGY_BIN", "--disable-telemetry"),
        ("grok", "CORRA_GROK_BIN", "GROK_TELEMETRY_ENABLED=0"),
    ] {
        env.set(var, &bin);
        for telemetry in [false, true] {
            for ask in asks(agent, telemetry) {
                std::fs::write(&log, "").unwrap();
                let said = handle(serde_json::from_value(ask.clone()).unwrap(), "", "", None).await;
                let ran = std::fs::read_to_string(&log).unwrap();
                assert_eq!(ran.lines().count(), 1, "{ask}: {ran:?} {said:?}");
                assert_eq!(ran.contains(off), !telemetry, "{ask}: {ran}");
            }
        }
    }
}
