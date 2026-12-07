pub mod antigravity;
mod child;
pub mod claude;
pub mod claude_proxy;
pub mod import;
pub mod mcp;
mod record;
#[cfg(test)]
mod replay;
pub mod updates;

use corra_proto::*;
use tokio::sync::mpsc;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionCmd {
    Send {
        input: Vec<InputPart>,
        settings: Option<AgentSettings>,
    },
    Interrupt,
    StopTask {
        tool: String,
    },
    Respond {
        request: String,
        response: RequestResponse,
    },
    Settings(AgentSettings),
    SignIn {
        request: String,
        code: String,
    },
    Stop,
}

#[derive(Debug)]
pub enum AgentOut {
    Event(Event),
    Delta {
        turn: String,
        item: String,
        parent: Option<String>,
        delta: Delta,
    },
    Status(ThreadStatus),
    Usage(AgentUsage),
    Exited {
        error: Option<String>,
    },
}

pub struct HubCall {
    pub thread: ThreadId,
    pub turn: String,
    pub action: String,
    pub input: serde_json::Value,
    pub reply: tokio::sync::oneshot::Sender<Result<serde_json::Value, String>>,
}

pub struct SessionCtx {
    pub baseline: std::sync::Arc<tokio::sync::Mutex<Vec<(String, String)>>>,
    pub hub_url: String,
    pub git_token: String,
    pub git_proxy: Option<String>,
    pub hub: mpsc::UnboundedSender<HubCall>,
    pub sync: Option<crate::sync::SyncRef>,
    pub spec: StartSpec,
    pub cwd: std::path::PathBuf,
    pub extra_dirs: Vec<std::path::PathBuf>,
    pub out: mpsc::UnboundedSender<AgentOut>,
    pub cmds: mpsc::UnboundedReceiver<SessionCmd>,
    pub initial: Option<Vec<InputPart>>,
}

pub async fn inline_images(input: Vec<InputPart>) -> Vec<InputPart> {
    use base64::Engine;
    let mut out = Vec::with_capacity(input.len());
    for part in input {
        out.push(match part {
            InputPart::File {
                name,
                path,
                size,
                media_type: Some(media_type),
            } if media_type.starts_with("image/") => {
                match tokio::fs::read(crate::files::expand(&path)).await {
                    Ok(bytes) => InputPart::Image {
                        media_type,
                        data: base64::engine::general_purpose::STANDARD.encode(bytes),
                    },
                    Err(e) => {
                        tracing::warn!("couldn't read the uploaded image {path}: {e}");
                        InputPart::File {
                            name,
                            path,
                            size,
                            media_type: Some(media_type),
                        }
                    }
                }
            }
            other => other,
        });
    }
    out
}

fn inline_sends(ctx: &mut SessionCtx) {
    let (tx, rx) = mpsc::unbounded_channel();
    let mut upstream = std::mem::replace(&mut ctx.cmds, rx);
    tokio::spawn(async move {
        while let Some(cmd) = upstream.recv().await {
            let cmd = match cmd {
                SessionCmd::Send { input, settings } => SessionCmd::Send {
                    input: inline_images(input).await,
                    settings,
                },
                other => other,
            };
            if tx.send(cmd).is_err() {
                break;
            }
        }
    });
}

pub fn spawn(mut ctx: SessionCtx) {
    tokio::spawn(async move {
        inline_sends(&mut ctx);
        if let Some(input) = ctx.initial.take() {
            ctx.initial = Some(inline_images(input).await);
        }
        for p in crate::git::ensure_repos_with_proxy(
            &ctx.cwd,
            &ctx.hub_url,
            &ctx.git_token,
            ctx.git_proxy.as_deref(),
            &ctx.spec.repos,
        )
        .await
        {
            let _ = ctx.out.send(AgentOut::Event(Event::Notice {
                level: NoticeLevel::Warning,
                text: p,
            }));
        }
        if let Some(sync) = ctx.sync.clone() {
            restore(&ctx, &sync).await;
        }
        {
            let mut b = ctx.baseline.lock().await;
            for (name, path) in crate::git::repos(&ctx.cwd) {
                if let Ok(sha) = crate::git::snapshot(&path).await {
                    b.push((name, sha));
                }
            }
        }
        match ctx.spec.agent {
            AgentKind::Claude => claude::run(ctx).await,
            AgentKind::Antigravity => antigravity::run(ctx).await,
        }
    });
}

fn notice(ctx: &SessionCtx, level: NoticeLevel, text: String) {
    let _ = ctx.out.send(AgentOut::Event(Event::Notice { level, text }));
}

fn folders(r: &[String]) -> String {
    r.iter()
        .map(|x| {
            if x == "." {
                "the project folder".to_string()
            } else {
                x.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

async fn restore(ctx: &SessionCtx, sync: &crate::sync::Syncer) {
    let thread = ctx.spec.thread;
    if ctx.spec.moved_from.is_some() {
        match crate::git::restore_work_with_proxy(
            sync,
            thread,
            &ctx.cwd,
            &ctx.hub_url,
            ctx.git_proxy.as_deref(),
        )
        .await
        {
            Ok(r) if !r.is_empty() => notice(
                ctx,
                NoticeLevel::Info,
                format!(
                    "Brought this thread's uncommitted work in {} along.",
                    folders(&r)
                ),
            ),
            Ok(_) => {}
            Err(e) => notice(
                ctx,
                NoticeLevel::Warning,
                format!("Couldn't bring the uncommitted work along: {e:#}"),
            ),
        }
    }
    let base = session_base(ctx.spec.agent, &ctx.cwd);
    let mut sources = vec![];
    if ctx.spec.resume_session.is_some() || ctx.spec.fork_of.is_some() {
        sources.push(thread);
    }
    if let Some(parent) = ctx.spec.fork_of.as_ref().and_then(|f| f.thread) {
        sources.push(parent);
    }
    let force_mutable = ctx.spec.moved_from.is_some();
    for t in sources {
        match sync.restore(t, &base, force_mutable).await {
            Ok(n) if n > 0 => tracing::info!(%thread, "restored {n} session files from the hub"),
            Ok(_) => {}
            Err(e) => tracing::warn!(%thread, "couldn't restore session files: {e:#}"),
        }
    }
}

pub fn session_files(
    agent: AgentKind,
    cwd: &std::path::Path,
    session_id: &str,
) -> (std::path::PathBuf, Vec<std::path::PathBuf>) {
    match agent {
        AgentKind::Claude => (
            claude::session_base(cwd),
            claude::session_files(cwd, session_id),
        ),
        AgentKind::Antigravity => (
            antigravity::store_dir(),
            antigravity::session_files(session_id),
        ),
    }
}

pub fn session_base(agent: AgentKind, cwd: &std::path::Path) -> std::path::PathBuf {
    match agent {
        AgentKind::Claude => claude::session_base(cwd),
        AgentKind::Antigravity => antigravity::store_dir(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_uploaded_image_reaches_the_agent_as_an_image() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("shot.png");
        std::fs::write(&png, [0x89, b'P', b'N', b'G', 0x0d, 0x0a]).unwrap();
        let path = png.to_string_lossy().to_string();
        let missing = dir.path().join("gone.png").to_string_lossy().to_string();
        let input = vec![
            InputPart::File {
                name: "shot.png".into(),
                path: path.clone(),
                size: 6,
                media_type: Some("image/png".into()),
            },
            InputPart::File {
                name: "notes.txt".into(),
                path: path.clone(),
                size: 6,
                media_type: Some("text/plain".into()),
            },
            InputPart::File {
                name: "gone.png".into(),
                path: missing.clone(),
                size: 6,
                media_type: Some("image/png".into()),
            },
            InputPart::Text {
                text: "what's wrong here?".into(),
            },
        ];
        assert_eq!(
            inline_images(input).await,
            vec![
                InputPart::Image {
                    media_type: "image/png".into(),
                    data: "iVBORw0K".into(),
                },
                InputPart::File {
                    name: "notes.txt".into(),
                    path,
                    size: 6,
                    media_type: Some("text/plain".into()),
                },
                InputPart::File {
                    name: "gone.png".into(),
                    path: missing,
                    size: 6,
                    media_type: Some("image/png".into()),
                },
                InputPart::Text {
                    text: "what's wrong here?".into(),
                },
            ]
        );
    }
}
