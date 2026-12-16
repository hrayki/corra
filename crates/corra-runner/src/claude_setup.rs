use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};

const URL_WAIT: Duration = Duration::from_secs(60);
const TOKEN_WAIT: Duration = Duration::from_secs(90);
const LIFETIME: Duration = Duration::from_secs(15 * 60);
const KEEP_OUT: &[&str] = &[
    "CLAUDE_CODE_OAUTH_TOKEN",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CONFIG_DIR",
    "XDG_CONFIG_HOME",
    "CORRA_TOKEN",
    "CORRA_TOKEN_FILE",
];

struct Run {
    input: mpsc::UnboundedSender<Vec<u8>>,
    seen: watch::Receiver<Seen>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Clone, Default)]
struct Seen {
    text: String,
    ended: bool,
}

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("couldn't remove the Claude sign-in's home: {e}");
        }
    }
}

#[derive(Default)]
struct Runs {
    live: HashMap<String, Run>,
    stopped: HashMap<String, Instant>,
}

fn runs() -> &'static Mutex<Runs> {
    static RUNS: OnceLock<Mutex<Runs>> = OnceLock::new();
    RUNS.get_or_init(Default::default)
}

const CANCELLED: &str = "This sign-in was cancelled.";

pub async fn stop(id: &str) {
    let run = {
        let mut runs = runs().lock().unwrap();
        let run = runs.live.remove(id);
        if run.is_none() {
            runs.stopped.retain(|_, at| at.elapsed() < LIFETIME);
            runs.stopped.insert(id.to_string(), Instant::now());
        }
        run
    };
    if let Some(run) = run {
        end(run).await;
    }
}

async fn done(id: &str) {
    let run = runs().lock().unwrap().live.remove(id);
    if let Some(run) = run {
        end(run).await;
    }
}

async fn end(run: Run) {
    run.task.abort();
    if let Err(e) = run.task.await
        && !e.is_cancelled()
    {
        tracing::warn!("the Claude sign-in ended badly: {e}");
    }
}

fn home(id: &str) -> Result<Home> {
    use std::os::unix::fs::DirBuilderExt;
    let safe: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    let dir = std::env::temp_dir().join(format!("corra-claude-sign-in-{safe}"));
    if let Err(e) = std::fs::remove_dir_all(&dir)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(e.into());
    }
    std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
    Ok(Home(dir))
}

fn spawn(
    bin: &Path,
    home: &Path,
) -> Result<(
    pty_process::OwnedReadPty,
    pty_process::OwnedWritePty,
    tokio::process::Child,
)> {
    let (pty, pts) = pty_process::open()?;
    pty.resize(pty_process::Size::new(50, 400))?;
    let mut cmd = pty_process::Command::new(bin)
        .arg("setup-token")
        .current_dir(home)
        .env("HOME", home)
        .env("TERM", "xterm-256color")
        .kill_on_drop(true);
    for var in KEEP_OUT {
        cmd = cmd.env_remove(var);
    }
    let child = cmd.spawn(pts)?;
    let (reader, writer) = pty.into_split();
    Ok((reader, writer, child))
}

pub async fn start(id: String) -> Result<Value> {
    let bin = PathBuf::from(crate::agents::claude::claude_bin());
    if !bin.is_absolute() || !bin.is_file() {
        bail!("Claude Code isn't installed on this machine.");
    }
    start_with(&bin, id).await
}

async fn start_with(bin: &Path, id: String) -> Result<Value> {
    if runs().lock().unwrap().stopped.remove(&id).is_some() {
        bail!(CANCELLED);
    }
    done(&id).await;
    let home = home(&id)?;
    let (mut reader, mut writer, mut child) = spawn(bin, &home.0)?;
    let (input, mut typed) = mpsc::unbounded_channel::<Vec<u8>>();
    let (tell, seen) = watch::channel(Seen::default());
    let task = tokio::spawn(async move {
        let _home = home;
        let mut raw = Vec::new();
        let mut buf = vec![0u8; 8192];
        let deadline = tokio::time::sleep(LIFETIME);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                n = reader.read(&mut buf) => match n {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        raw.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&raw).into_owned();
                        tell.send_modify(|s| s.text = text);
                    }
                },
                Some(bytes) = typed.recv() => {
                    if writer.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
                () = &mut deadline => break,
            }
        }
        if let Err(e) = child.kill().await {
            tracing::debug!("the Claude sign-in had already ended: {e}");
        }
        tell.send_modify(|s| s.ended = true);
    });
    let run = Run {
        input,
        seen: seen.clone(),
        task,
    };
    let refused = {
        let mut runs = runs().lock().unwrap();
        if runs.stopped.remove(&id).is_some() {
            Some(run)
        } else {
            runs.live.insert(id.clone(), run);
            None
        }
    };
    if let Some(run) = refused {
        end(run).await;
        bail!(CANCELLED);
    }
    match wait_for(seen, URL_WAIT, |text, _| sign_in_url(text)).await {
        Ok(url) => Ok(json!({ "url": url })),
        Err(e) => {
            done(&id).await;
            Err(e)
        }
    }
}

pub async fn code(id: &str, code: &str) -> Result<Value> {
    let (input, seen) = {
        let runs = runs().lock().unwrap();
        let run = runs
            .live
            .get(id)
            .ok_or_else(|| anyhow!("This sign-in has ended. Start it again."))?;
        (run.input.clone(), run.seen.clone())
    };
    let said = seen.borrow().text.len();
    let typed = input
        .send(code.trim().as_bytes().to_vec())
        .and_then(|()| input.send(b"\r".to_vec()));
    if typed.is_err() {
        done(id).await;
        bail!("This sign-in has ended. Start it again.");
    }
    let got = wait_for(seen, TOKEN_WAIT, |text, ended| {
        token(text, ended).or_else(|| refused(text.get(said..).unwrap_or_default()).map(Err))
    })
    .await;
    done(id).await;
    match got? {
        Ok(token) => Ok(json!({ "token": token })),
        Err(why) => bail!("Claude Code didn't accept that code: {why}"),
    }
}

async fn wait_for<T>(
    mut seen: watch::Receiver<Seen>,
    within: Duration,
    found: impl Fn(&str, bool) -> Option<T>,
) -> Result<T> {
    let wait = async {
        loop {
            let now = seen.borrow_and_update().clone();
            if let Some(v) = found(&now.text, now.ended) {
                return Ok(v);
            }
            if now.ended || seen.changed().await.is_err() {
                return Err(anyhow!(
                    "Claude Code stopped before it finished: {}",
                    last_line(&plain(&now.text))
                ));
            }
        }
    };
    tokio::time::timeout(within, wait).await.map_err(|_| {
        anyhow!(
            "Claude Code didn't answer within {} seconds.",
            within.as_secs()
        )
    })?
}

fn sign_in_url(raw: &str) -> Option<String> {
    let linked = raw.split("\x1b]8;").skip(1).find_map(|rest| {
        let target = rest.split_once(';')?.1;
        let end = target.find(['\x07', '\x1b']).unwrap_or(target.len());
        let url = &target[..end];
        url.starts_with("https://").then(|| url.to_string())
    });
    linked.or_else(|| {
        let text = plain(raw);
        let at = text.find("https://claude.ai/")?;
        let url: String = text[at..]
            .chars()
            .take_while(|c| !c.is_whitespace())
            .collect();
        Some(url)
    })
}

fn token(raw: &str, ended: bool) -> Option<Result<String, String>> {
    let text = plain(raw);
    let rest = &text[text.find("sk-ant-oat")?..];
    let len = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .unwrap_or(rest.len());
    let whole = ended || rest[len..].starts_with(char::is_whitespace);
    (len > 40 && whole).then(|| Ok(rest[..len].to_string()))
}

fn refused(after: &str) -> Option<String> {
    let text = plain(after);
    text.lines()
        .map(str::trim)
        .find(|l| {
            let l = l.to_ascii_lowercase();
            l.contains("error") || l.contains("invalid") || l.contains("failed")
        })
        .map(str::to_string)
}

fn last_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty() && *l != ">")
        .unwrap_or("no output")
        .to_string()
}

fn plain(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                Some('[') => {
                    let mut last = ' ';
                    for n in chars.by_ref() {
                        last = n;
                        if ('@'..='~').contains(&n) {
                            break;
                        }
                    }
                    if matches!(last, 'G' | 'C') {
                        out.push(' ');
                    }
                }
                Some(']') => {
                    while let Some(n) = chars.next() {
                        if n == '\x07' || (n == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => {}
            c if c.is_control() && c != '\n' => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const STUB: &str = r#"#!/bin/sh
[ "$1" = setup-token ] || exit 2
[ -z "$CLAUDE_CODE_OAUTH_TOKEN" ] || exit 3
printf 'Browser didn'"'"'t open? Use the URL below to sign in\r\n\033]8;;https://claude.ai/oauth/authorize?xyz\007https://claude.ai/oauth/authorize?xyz\033]8;;\007\r\nPaste code here if prompted\r\n> '
read code
case "$code" in
  bad*) printf 'OAuth error: invalid_grant\r\n'; exit 1 ;;
  split*) printf 'Your OAuth token (valid for 1 year):\r\n\r\nsk-ant-oat01-%s0123456789abcdefghijklmnopqrstuvwxyz' "$code"; sleep 0.3; printf 'ABCDEFGHIJKLMNOPQRSTUVWXYZ\r\n'; sleep 30 ;;
esac
printf 'Your OAuth token (valid for 1 year):\r\n\r\nsk-ant-oat01-%s%s\r\n' "$code" abcdefghijklmnopqrstuvwxyz0123456789ABCD
sleep 30
"#;

    fn stub(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("claude");
        std::fs::write(&bin, STUB).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    fn gone(id: &str) -> bool {
        let home = std::env::temp_dir().join(format!("corra-claude-sign-in-{id}"));
        !home.exists() && !runs().lock().unwrap().live.contains_key(id)
    }

    #[tokio::test]
    async fn a_sign_in_gives_its_link_takes_the_code_and_returns_the_token_then_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let bin = stub(dir.path());
        let id = format!("test-{}", std::process::id());
        let opened = start_with(&bin, id.clone()).await.unwrap();
        assert_eq!(opened["url"], "https://claude.ai/oauth/authorize?xyz");
        let done = code(&id, " c0de ").await.unwrap();
        assert_eq!(
            done["token"],
            "sk-ant-oat01-c0deabcdefghijklmnopqrstuvwxyz0123456789ABCD"
        );
        assert!(gone(&id));

        let split = format!("{id}-split");
        start_with(&bin, split.clone()).await.unwrap();
        let done = code(&split, "split").await.unwrap();
        assert_eq!(
            done["token"],
            "sk-ant-oat01-split0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ",
            "the token printed in two reads comes back whole"
        );
        assert!(gone(&split));

        let refused = format!("{id}-bad");
        start_with(&bin, refused.clone()).await.unwrap();
        let e = code(&refused, "bad").await.unwrap_err().to_string();
        assert_eq!(
            e,
            "Claude Code didn't accept that code: OAuth error: invalid_grant"
        );
        assert!(gone(&refused));

        let stopped = format!("{id}-stop");
        start_with(&bin, stopped.clone()).await.unwrap();
        stop(&stopped).await;
        assert!(gone(&stopped));
        let e = code(&stopped, "c0de").await.unwrap_err().to_string();
        assert_eq!(e, "This sign-in has ended. Start it again.");

        let early = format!("{id}-early");
        stop(&early).await;
        let e = start_with(&bin, early.clone())
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            e, "This sign-in was cancelled.",
            "a stop that came first wins"
        );
        assert!(gone(&early));
    }

    const PROMPT: &str = "\x1b7\x1b[r\x1b8\x1b[?25h\x1b[?25l\x1b[?2004h\x1b[38;5;174mWelcome\x1b[9Gto\x1b[12GClaude\x1b[19GCode\x1b[24G\x1b[38;5;246mv2.1.346\x1b[39m\r\r\n\r\r\n\x1b[2GBrowser\x1b[10Gdidn't\x1b[17Gopen?\x1b[23GUse\x1b[27Gthe\x1b[31GURL\x1b[35Gbelow\x1b[41Gto\x1b[44Gsign\x1b[49Gin\x1b[52G\x1b[38;5;246m(c\x1b[55Gto\x1b[58Gcopy)\x1b[39m\r\r\n\r\r\n\x1b]8;id=183i124;https://claude.ai/oauth/authorize?IhwyqddcsKvXGR_p1eacVJE20ta_bdEwF0IOpLbtPrF8\x07\x1b[38;5;246mhttps://claude.ai/oauth/authorize?IhwyqddcsKvXGR_p1eacVJE20ta_bdEwF0IOpLbtPrF8\x1b[39m\x1b]8;;\x07\r\r\n\r\r\n\x1b[2GPaste\x1b[8Gcode\x1b[13Ghere\x1b[18Gif\x1b[21Gprompted\r\r\n\x1b[2G\x1b[38;5;246m>\x1b[4G\x1b[39m\x1b[7m \x1b[27m\r\r\n";

    #[test]
    fn the_real_prompt_gives_its_sign_in_link() {
        assert_eq!(
            sign_in_url(PROMPT).as_deref(),
            Some("https://claude.ai/oauth/authorize?IhwyqddcsKvXGR_p1eacVJE20ta_bdEwF0IOpLbtPrF8")
        );
        assert!(plain(PROMPT).contains("Paste code here if prompted"));
        assert!(token(PROMPT, true).is_none());
    }

    #[test]
    fn the_token_comes_out_whole_and_a_refusal_says_why() {
        let done = format!(
            "{PROMPT}\x1b[2G\x1b[32m\u{2713}\x1b[39m Long-lived authentication token created\r\r\n\x1b[2GYour OAuth token (valid for 1 year):\r\r\n\x1b[2Gsk-ant-oat01-{}\r\r\n",
            "A1b2_C3d4-".repeat(9)
        );
        assert_eq!(
            token(&done, false),
            Some(Ok(format!("sk-ant-oat01-{}", "A1b2_C3d4-".repeat(9))))
        );
        let cut = &done[..done.len() - 40];
        assert_eq!(token(cut, false), None);
        assert_eq!(
            token(&format!("{cut}\x1b[39m"), false),
            None,
            "a read that ends in a colour code after part of the token"
        );
        let whole = format!("sk-ant-oat01-{}", "A1b2_C3d4-".repeat(9));
        assert!(
            matches!(token(cut, true), Some(Ok(t)) if t.len() > 40 && whole.starts_with(&t)),
            "once the process has exited, what it printed is all there is"
        );
        let after = "\r\r\n\x1b[2G\x1b[31mOAuth error: invalid_grant\x1b[39m\r\r\n";
        assert_eq!(
            refused(after).as_deref(),
            Some("OAuth error: invalid_grant")
        );
    }
}
