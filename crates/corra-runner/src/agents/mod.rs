pub mod acp;
pub mod antigravity;
mod child;
pub mod claude;
pub mod codex;
pub mod mcp;
pub mod opencode;
mod record;
#[cfg(test)]
mod replay;
pub mod session;
pub mod title;
pub mod updates;

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use corra_proto::*;
use futures_util::future::BoxFuture;
use tokio::sync::mpsc;

use corra_proto::reply::{AgentSessions, FoundSession, Missed};
use corra_proto::runner::AgentEnv;
use updates::{Found, Places, Release};

pub type Env = Vec<(String, String)>;

pub struct Wanted {
    pub session: String,
    pub cwd: Option<String>,
    pub env: Env,
}

#[derive(Debug, serde::Serialize)]
pub struct Brought {
    pub cwd: String,
    pub title: String,
    pub updated_at: i64,
    pub history: Vec<(i64, Event)>,
}

#[derive(Debug, serde::Serialize)]
pub struct Titled {
    pub title: String,
    pub models: Vec<ModelUsage>,
}

const LISTING_FOR: std::time::Duration = std::time::Duration::from_secs(60);

pub async fn found_sessions(agents: Vec<AgentEnv>) -> AgentSessions {
    let lists = futures_util::future::join_all(
        agents
            .into_iter()
            .filter(|a| harness(a.agent).installed().is_some())
            .map(|a| async move {
                let listed = tokio::time::timeout(LISTING_FOR, harness(a.agent).sessions(a.env))
                    .await
                    .unwrap_or_else(|_| {
                        Err(anyhow::anyhow!(
                            "{} took too long to list its sessions",
                            a.agent.name()
                        ))
                    });
                (a.agent, listed)
            }),
    )
    .await;
    let mut out = AgentSessions::default();
    for (agent, listed) in lists {
        match listed {
            Ok(list) => out.sessions.extend(list),
            Err(e) => out.missed.push(Missed {
                agent,
                error: format!("{e:#}"),
            }),
        }
    }
    out.sessions.retain(|s| !title::is_folder(&s.cwd));
    out.sessions
        .sort_by_key(|s| std::cmp::Reverse(s.updated_at));
    out
}

pub trait Harness: Sync {
    fn kind(&self) -> AgentKind;

    fn installed(&self) -> Option<PathBuf>;

    fn session_base(&self, cwd: &Path) -> PathBuf;

    fn session_files(&self, cwd: &Path, session: &str) -> Vec<PathBuf>;

    fn export_dir(&self, _session: &str) -> Option<PathBuf> {
        None
    }

    fn export_session(
        &'static self,
        _cwd: PathBuf,
        _session: String,
        files: Vec<PathBuf>,
    ) -> BoxFuture<'static, Result<Vec<PathBuf>>> {
        Box::pin(async { Ok(files) })
    }

    fn run(&'static self, ctx: SessionCtx) -> BoxFuture<'static, ()>;

    fn sessions(&'static self, env: Env) -> BoxFuture<'static, Result<Vec<FoundSession>>>;

    fn bring_in(&'static self, wanted: Wanted) -> BoxFuture<'static, Result<Brought>>;

    fn title(&'static self, prompt: String, env: Env) -> BoxFuture<'static, Result<Titled>>;

    fn forget(&self, cwd: &Path, session: &str) {
        for f in self.session_files(cwd, session) {
            if let Err(e) = std::fs::remove_file(&f) {
                tracing::warn!("couldn't remove {}: {e}", f.display());
            }
        }
    }

    fn pinned(&self) -> bool {
        false
    }

    fn owns(&self, places: &Places, found: &Found) -> bool;

    fn latest<'a>(
        &'a self,
        client: &'a reqwest::Client,
        places: &'a Places,
    ) -> BoxFuture<'a, Result<Release>>;

    fn update<'a>(
        &'a self,
        client: &'a reqwest::Client,
        places: &'a Places,
        release: &'a Release,
    ) -> BoxFuture<'a, Result<String>>;

    fn install_dirs(&self, places: &Places) -> Vec<PathBuf>;

    fn skills_folder(&self) -> Option<PathBuf> {
        None
    }

    fn usage(&'static self) -> BoxFuture<'static, Result<AgentUsage>> {
        let name = self.kind().name();
        Box::pin(async move { bail!("{name} doesn't report its usage to corra") })
    }
}

const HARNESSES: [&dyn Harness; 4] = [
    &claude::Claude,
    &antigravity::Antigravity,
    &codex::Codex,
    &opencode::Opencode,
];

pub fn found() -> Found {
    let mut bins = std::collections::HashMap::new();
    let mut pinned = std::collections::HashSet::new();
    for h in HARNESSES {
        if let Some(bin) = h.installed() {
            bins.insert(h.kind(), bin);
        }
        if h.pinned() {
            pinned.insert(h.kind());
        }
    }
    Found::new(bins, pinned)
}

pub fn skill_folders() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = vec![];
    for dir in HARNESSES.into_iter().filter_map(|h| h.skills_folder()) {
        if !out.contains(&dir) {
            out.push(dir);
        }
    }
    out
}

pub fn session_vars(
    hub_url: &str,
    git_proxy: Option<&str>,
    thread: Option<ThreadId>,
    project: Option<ProjectId>,
    github_sign_in: bool,
) -> Vec<(String, String)> {
    let mut env = crate::mise::session_env(project);
    env.extend(crate::git::session_env_pairs(
        hub_url,
        git_proxy,
        thread,
        github_sign_in,
    ));
    if github_sign_in {
        let path = env
            .iter()
            .rfind(|(k, _)| k == "PATH")
            .map(|(_, v)| std::ffi::OsString::from(v))
            .or_else(|| std::env::var_os("PATH"));
        if let Some(path) = crate::gh::with_wrapper(path) {
            env.retain(|(k, _)| k != "PATH");
            env.push(("PATH".into(), path.to_string_lossy().into_owned()));
        }
    }
    env
}

pub fn session_env(cmd: &mut tokio::process::Command, ctx: &SessionCtx) {
    for (k, v) in session_vars(
        &ctx.hub_url,
        ctx.git_proxy.as_deref(),
        Some(ctx.spec.thread),
        ctx.spec.project,
        ctx.spec.github_sign_in,
    ) {
        cmd.env(k, v);
    }
    let Some(s) = &ctx.spec.shared else { return };
    for (vars, value) in [
        (["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"], &s.git_name),
        (["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"], &s.git_email),
    ] {
        if !value.is_empty() {
            for v in vars {
                cmd.env(v, value);
            }
        }
    }
}

pub fn harness(kind: AgentKind) -> &'static dyn Harness {
    HARNESSES
        .into_iter()
        .find(|h| h.kind() == kind)
        .expect("every agent has a harness")
}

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
    Title(String),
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
    pub out: session::Out,
    pub cmds: mpsc::UnboundedReceiver<SessionCmd>,
    pub initial: Option<Vec<InputPart>>,
}

pub fn runtime_context(ctx: &SessionCtx) -> String {
    let mut out = format!(
        "You are working in a corra thread on this machine. The project folder is {}.",
        ctx.cwd.display()
    );
    if !ctx.extra_dirs.is_empty() {
        let dirs: Vec<String> = ctx
            .extra_dirs
            .iter()
            .map(|d| d.display().to_string())
            .collect();
        out.push_str(&format!(" You can also use {}.", dirs.join(", ")));
    }
    if let Some(given) = ctx.spec.context.as_deref().filter(|c| !c.trim().is_empty()) {
        out.push_str("\n\n");
        out.push_str(given.trim_end());
    }
    let shared = ctx.spec.shared.as_ref().map_or("", |s| s.rules.trim());
    for rules in [shared, ctx.spec.rules.trim()] {
        if !rules.is_empty() {
            out.push_str("\n\n");
            out.push_str(rules);
        }
    }
    out
}

pub async fn inline_images(input: Vec<InputPart>, uploads: &std::path::Path) -> Vec<InputPart> {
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
                let file = crate::paths::expand(&path);
                match tokio::fs::read(&file).await {
                    Ok(bytes) => {
                        remove_upload(&file, uploads).await;
                        InputPart::Image {
                            media_type,
                            data: base64::engine::general_purpose::STANDARD.encode(bytes),
                        }
                    }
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

async fn remove_upload(file: &std::path::Path, uploads: &std::path::Path) {
    let (Ok(file), Ok(uploads)) = (
        tokio::fs::canonicalize(file).await,
        tokio::fs::canonicalize(uploads).await,
    ) else {
        return;
    };
    if file != uploads
        && file.starts_with(&uploads)
        && let Err(e) = tokio::fs::remove_file(&file).await
    {
        tracing::warn!("couldn't remove the inlined upload {}: {e}", file.display());
    }
}

fn inline_sends(ctx: &mut SessionCtx) {
    let (tx, rx) = mpsc::unbounded_channel();
    let mut upstream = std::mem::replace(&mut ctx.cmds, rx);
    let uploads = crate::paths::upload_dir(ctx.spec.thread);
    tokio::spawn(async move {
        while let Some(cmd) = upstream.recv().await {
            let cmd = match cmd {
                SessionCmd::Send { input, settings } => SessionCmd::Send {
                    input: inline_images(input, &uploads).await,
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
            ctx.initial =
                Some(inline_images(input, &crate::paths::upload_dir(ctx.spec.thread)).await);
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
            ctx.out.notice(NoticeLevel::Warning, p);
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
        harness(ctx.spec.agent).run(ctx).await;
    });
}

pub use crate::paths::on_path;

fn drop_exports(ctx: &SessionCtx) {
    let sessions = [
        ctx.spec.resume_session.as_deref(),
        ctx.spec.fork_of.as_ref().map(|f| f.session.as_str()),
    ];
    for dir in sessions
        .into_iter()
        .flatten()
        .filter_map(|s| harness(ctx.spec.agent).export_dir(s))
    {
        if let Err(e) = std::fs::remove_dir_all(&dir)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("couldn't remove the old {}: {e}", dir.display());
        }
    }
}

async fn restore(ctx: &SessionCtx, sync: &crate::sync::Syncer) {
    let thread = ctx.spec.thread;
    let base = harness(ctx.spec.agent).session_base(&ctx.cwd);
    let mut sources = vec![];
    if ctx.spec.resume_session.is_some() || ctx.spec.fork_of.is_some() {
        sources.push(thread);
    }
    if let Some(parent) = ctx.spec.fork_of.as_ref().and_then(|f| f.thread) {
        sources.push(parent);
    }
    drop_exports(ctx);
    for t in sources {
        match sync.restore(t, &base).await {
            Ok(n) if n > 0 => tracing::info!(%thread, "restored {n} session files from the hub"),
            Ok(_) => {}
            Err(e) => tracing::warn!(%thread, "couldn't restore session files: {e:#}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_agent_has_exactly_one_harness() {
        for kind in AgentKind::ALL {
            assert_eq!(
                HARNESSES.iter().filter(|h| h.kind() == kind).count(),
                1,
                "{kind:?}"
            );
            assert_eq!(harness(kind).kind(), kind);
        }
        assert_eq!(HARNESSES.len(), AgentKind::ALL.len());
    }

    const PNG: [u8; 6] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a];

    fn file(name: &str, path: &std::path::Path, media_type: &str) -> InputPart {
        InputPart::File {
            name: name.into(),
            path: path.to_string_lossy().to_string(),
            size: 6,
            media_type: Some(media_type.into()),
        }
    }

    #[tokio::test]
    async fn an_uploaded_image_reaches_the_agent_inline_and_leaves_the_disk() {
        let root = tempfile::tempdir().unwrap();
        let uploads = root.path().join("uploads").join(new_id().to_string());
        let elsewhere = root.path().join("elsewhere");
        std::fs::create_dir_all(&uploads).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        let shot = uploads.join("a1-shot.png");
        let notes = uploads.join("a2-notes.txt");
        let screen = elsewhere.join("screen.png");
        let linked = uploads.join("a3-linked.png");
        std::fs::write(&shot, PNG).unwrap();
        std::fs::write(&notes, PNG).unwrap();
        std::fs::write(&screen, PNG).unwrap();
        std::os::unix::fs::symlink(&screen, &linked).unwrap();
        let sneaky = uploads
            .join("..")
            .join("..")
            .join("elsewhere")
            .join("screen.png");
        let missing = uploads.join("gone.png");
        let inlined = InputPart::Image {
            media_type: "image/png".into(),
            data: "iVBORw0K".into(),
        };
        let input = vec![
            file("shot.png", &shot, "image/png"),
            file("notes.txt", &notes, "text/plain"),
            file("screen.png", &screen, "image/png"),
            file("screen.png", &sneaky, "image/png"),
            file("linked.png", &linked, "image/png"),
            file("gone.png", &missing, "image/png"),
            InputPart::Text {
                text: "what's wrong here?".into(),
            },
        ];
        assert_eq!(
            inline_images(input, &uploads).await,
            vec![
                inlined.clone(),
                file("notes.txt", &notes, "text/plain"),
                inlined.clone(),
                inlined.clone(),
                inlined,
                file("gone.png", &missing, "image/png"),
                InputPart::Text {
                    text: "what's wrong here?".into(),
                },
            ]
        );
        assert!(!shot.exists(), "the inlined upload stayed on disk");
        assert!(notes.exists(), "a file that isn't an image went");
        assert!(
            screen.exists(),
            "an image outside the thread's uploads went"
        );
        assert!(
            linked.symlink_metadata().is_ok(),
            "a link out of the uploads went"
        );
    }
}
