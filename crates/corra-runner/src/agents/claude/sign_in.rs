use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use anyhow::Result;
use corra_proto::*;
use serde_json::{Value, json};
use tokio::process::Command;

use super::{State, claude_bin, config_dir, start_turn};
use crate::agents::acp::login::Login;
use crate::agents::{Message, SessionCmd, SessionCtx, session_env};

const LOGINS: [&str; 3] = [
    "CLAUDE_CODE_OAUTH_TOKEN",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
];
const STATUS_WAIT: Duration = Duration::from_secs(20);
pub(super) const REFUSED: &str =
    "Claude Code isn't signed in on this computer any more. Send the message again to sign in.";

static REFUSED_AT: Mutex<Option<SystemTime>> = Mutex::new(None);

pub(super) fn uses_own_login(ctx: &SessionCtx) -> bool {
    !ctx.managed
        && !ctx.spec.agent_env.iter().any(|(k, v)| {
            !v.is_empty() && (LOGINS.contains(&k.as_str()) || k == "ANTHROPIC_BASE_URL")
        })
}

pub(super) fn refused() {
    *REFUSED_AT.lock().unwrap() = Some(SystemTime::now());
}

fn still_refused() -> bool {
    let Some(at) = *REFUSED_AT.lock().unwrap() else {
        return false;
    };
    let saved =
        std::fs::metadata(config_dir().join(".credentials.json")).and_then(|m| m.modified());
    saved.is_ok_and(|saved| saved <= at)
}

pub(super) fn says_signed_out(status: &Value) -> bool {
    status["loggedIn"] == false
        && status["authMethod"] == "none"
        && status["apiProvider"] == "firstParty"
}

fn command(env: &[(String, String)], args: [&str; 2]) -> Command {
    let mut cmd = Command::new(claude_bin());
    cmd.args(args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .env_remove("CLAUDECODE")
        .env_remove("NODE_OPTIONS")
        .env_remove("CORRA_TOKEN")
        .env_remove("CORRA_TOKEN_FILE")
        .env("BROWSER", "true")
        .env("DISABLE_AUTOUPDATER", "1")
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    cmd
}

async fn signed_out(ctx: &SessionCtx) -> bool {
    let mut cmd = command(&ctx.spec.agent_env, ["auth", "status"]);
    session_env(&mut cmd, ctx);
    cmd.current_dir(&ctx.cwd).stdin(Stdio::null());
    let Ok(Ok(out)) = tokio::time::timeout(STATUS_WAIT, cmd.output()).await else {
        return false;
    };
    serde_json::from_slice(&out.stdout).is_ok_and(|v| says_signed_out(&v))
}

pub(super) async fn start(env: &[(String, String)]) -> Result<(Login, String)> {
    let mut cmd = command(env, ["auth", "login"]);
    cmd.current_dir(crate::paths::home()).stdin(Stdio::piped());
    Login::start(cmd, "claude").await
}

pub(super) enum Ready {
    Go(Vec<Message>),
    GaveUp,
}

pub(super) async fn first(ctx: &mut SessionCtx, st: &mut State) -> Result<Ready> {
    if !uses_own_login(ctx) || !(still_refused() || signed_out(ctx).await) {
        return Ok(Ready::Go(vec![]));
    }
    let Some(msg) = &ctx.initial else {
        return Ok(Ready::Go(vec![]));
    };
    let turn = msg.id.clone();
    start_turn(ctx, st, turn.clone(), msg.input.clone());
    let mut held = vec![];
    loop {
        let (login, url) = start(&ctx.spec.agent_env).await?;
        let request = format!("signin-{}", uuid::Uuid::now_v7());
        ctx.out.event(Event::Request {
            id: request.clone(),
            turn: turn.clone(),
            request: AgentRequest::HubAction {
                action: "agent.sign_in".into(),
                input: json!({ "agent": AgentKind::Claude.name(), "url": url }),
            },
        });
        ctx.out.status(ThreadStatus::Waiting);
        match answered(ctx, st, &request, login, &mut held).await? {
            Answer::SignedIn => {
                *REFUSED_AT.lock().unwrap() = None;
                ctx.out.notice(
                    NoticeLevel::Info,
                    "Signed in to Claude Code on this computer.".to_string(),
                );
                return Ok(Ready::Go(held));
            }
            Answer::Failed(why) => ctx.out.notice(
                NoticeLevel::Warning,
                format!("That sign-in didn't work{why}. Try again with the new link."),
            ),
            Answer::Declined(response) => {
                ctx.out.event(Event::RequestResolved {
                    id: request,
                    response,
                });
                for m in held {
                    ctx.out.user_message(&turn, &m.id, m.input);
                    ctx.out.unread(&m.id);
                }
                st.turns
                    .end(&ctx.out, TurnOutcome::Interrupted, None, None, None, None);
                ctx.out.status(ThreadStatus::Idle);
                return Ok(Ready::GaveUp);
            }
        }
    }
}

enum Answer {
    SignedIn,
    Failed(String),
    Declined(RequestResponse),
}

async fn answered(
    ctx: &mut SessionCtx,
    st: &mut State,
    request: &str,
    mut login: Login,
    held: &mut Vec<Message>,
) -> Result<Answer> {
    loop {
        let Some(cmd) = ctx.cmds.recv().await else {
            login.stop().await;
            return Ok(Answer::Declined(RequestResponse::CANCELLED));
        };
        match cmd {
            SessionCmd::SignIn { request: r, code } if r == request => {
                let failure = login.finish(&code).await?;
                ctx.out.status(ThreadStatus::Running);
                return Ok(match failure {
                    None => Answer::SignedIn,
                    Some(why) => {
                        let why = why.replace("Couldn't log in: ", "");
                        Answer::Failed(why.split(". ").next().unwrap_or_default().to_string())
                    }
                });
            }
            SessionCmd::Respond {
                request: r,
                response,
            } if r == request && !matches!(response, RequestResponse::Allow { .. }) => {
                login.stop().await;
                return Ok(Answer::Declined(response));
            }
            SessionCmd::Interrupt | SessionCmd::Stop => {
                login.stop().await;
                return Ok(Answer::Declined(RequestResponse::CANCELLED));
            }
            SessionCmd::Send {
                id,
                input,
                settings,
                note,
            } => {
                if let Some(s) = settings {
                    st.settings.merge(&s);
                }
                held.push(Message { id, input, note });
            }
            SessionCmd::Settings(s) => st.settings.merge(&s),
            SessionCmd::SignIn { .. }
            | SessionCmd::Respond { .. }
            | SessionCmd::StopTask { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::AgentOut;

    #[test]
    fn only_a_claude_code_with_no_login_at_all_is_signed_out() {
        let out = json!({ "loggedIn": false, "authMethod": "none", "apiProvider": "firstParty" });
        assert!(says_signed_out(&out));
        for (field, value) in [
            ("loggedIn", json!(true)),
            ("authMethod", json!("api_key_helper")),
            ("apiProvider", json!("bedrock")),
        ] {
            let mut other = out.clone();
            other[field] = value;
            assert!(!says_signed_out(&other), "{other}");
        }
        assert!(!says_signed_out(&Value::Null));
    }

    const CLAUDE: &str = r#"#!/bin/sh
case "$1 $2" in
"auth status")
  if [ -e "$0.in" ]; then echo '{"loggedIn":true}'; exit 0; fi
  echo '{"loggedIn":false,"authMethod":"none","apiProvider":"firstParty"}'; exit 1 ;;
"auth login")
  echo "If the browser didn't open, visit:"; echo "https://claude.ai/oauth/authorize?x"
  read -r code
  if [ "$code" = good ]; then touch "$0.in"; exit 0; fi
  echo "Couldn't log in: That code wasn't accepted." >&2; exit 1 ;;
esac
while read -r line; do echo "$line" >>"$0.heard"; case "$line" in *two*) exit 0 ;; esac; done
"#;

    async fn asked(out: &mut tokio::sync::mpsc::UnboundedReceiver<AgentOut>) -> String {
        loop {
            if let AgentOut::Event(Event::Request { id, request, .. }) = out.recv().await.unwrap() {
                let AgentRequest::HubAction { action, input } = request else {
                    panic!("asked something else: {request:?}");
                };
                assert_eq!(action, "agent.sign_in");
                assert_eq!(input["url"], "https://claude.ai/oauth/authorize?x");
                return id;
            }
        }
    }

    #[tokio::test]
    async fn a_signed_out_computer_signs_in_from_the_thread_and_then_runs_what_waited() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("claude");
        std::fs::write(&bin, CLAUDE).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        unsafe { std::env::set_var("CORRA_CLAUDE_BIN", &bin) };
        let (cmds, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (out_tx, mut out) = tokio::sync::mpsc::unbounded_channel();
        let mut ctx = crate::agents::tests::session(cmd_rx);
        ctx.out = crate::agents::session::Out::new(out_tx);
        ctx.spec.agent = AgentKind::Claude;
        ctx.cwd = dir.path().to_path_buf();
        let text = |t: &str| vec![InputPart::Text { text: t.into() }];
        ctx.initial = Some(Message {
            id: message_id(None),
            input: text("one"),
            note: None,
        });
        let running = tokio::spawn(super::super::run(ctx));

        let first = asked(&mut out).await;
        cmds.send(SessionCmd::Send {
            id: message_id(None),
            input: text("two"),
            settings: None,
            note: None,
        })
        .unwrap();
        let sign_in = |request, code: &str| SessionCmd::SignIn {
            request,
            code: code.into(),
        };
        cmds.send(sign_in(first, "bad")).unwrap();
        let second = asked(&mut out).await;
        cmds.send(sign_in(second, "good")).unwrap();
        running.await.unwrap();

        let heard = std::fs::read_to_string(dir.path().join("claude.heard")).unwrap();
        let (one, two) = (heard.find("one").unwrap(), heard.find("two").unwrap());
        assert!(one < two, "{heard}");
        let mut turns = 0;
        while let Ok(o) = out.try_recv() {
            turns += usize::from(matches!(o, AgentOut::Event(Event::TurnStarted { .. })));
        }
        assert_eq!(turns, 0, "the message that waited started a second turn");
    }
}
