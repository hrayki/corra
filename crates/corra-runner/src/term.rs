use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use corra_proto::runner::RunnerMsg;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc};

const SCROLLBACK: usize = 256 * 1024;
const MAX_INFLIGHT_CHUNKS: usize = 64;
const DRAIN_AFTER_EXIT: Duration = Duration::from_millis(500);
const HANG_UP_FOR: Duration = Duration::from_secs(2);
const RUNS_UNSEEN_FOR: Duration = Duration::from_secs(24 * 60 * 60);

pub type OutItem = (RunnerMsg, Option<OwnedSemaphorePermit>);

enum Cmd {
    Input(Vec<u8>),
    Resize(u16, u16),
}

struct Term {
    cmds: mpsc::UnboundedSender<Cmd>,
    close: Arc<Notify>,
    scrollback: Arc<Mutex<VecDeque<u8>>>,
    pty: OwnedFd,
    shell: Option<libc::pid_t>,
    used: Instant,
}

impl Term {
    fn runs_a_command(&self) -> bool {
        let foreground = unsafe { libc::tcgetpgrp(self.pty.as_raw_fd()) };
        foreground > 0 && Some(foreground) != self.shell
    }

    fn holds_an_update(&self) -> bool {
        self.runs_a_command() && still_wanted(self.used.elapsed())
    }
}

pub fn still_wanted(unused_for: Duration) -> bool {
    unused_for < RUNS_UNSEEN_FOR
}

fn hang_up(session: i32) {
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return;
    };
    for p in processes.flatten() {
        let Some(pid) = p.file_name().to_str().and_then(|n| n.parse().ok()) else {
            continue;
        };
        if unsafe { libc::getsid(pid) } == session {
            unsafe { libc::kill(pid, libc::SIGHUP) };
        }
    }
}

#[derive(Clone)]
pub struct Terms {
    map: Arc<Mutex<HashMap<String, Term>>>,
    permits: Arc<Semaphore>,
}

impl Default for Terms {
    fn default() -> Self {
        Terms {
            map: Default::default(),
            permits: Arc::new(Semaphore::new(MAX_INFLIGHT_CHUNKS)),
        }
    }
}

impl Terms {
    pub fn is_empty(&self) -> bool {
        self.map.lock().unwrap().is_empty()
    }

    pub fn ids(&self) -> Vec<String> {
        self.map.lock().unwrap().keys().cloned().collect()
    }

    pub fn holding_an_update(&self) -> Vec<String> {
        let map = self.map.lock().unwrap();
        map.iter()
            .filter(|(_, t)| t.holds_an_update())
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub fn unused_for(&self, wait: Duration) -> bool {
        let map = self.map.lock().unwrap();
        map.values().all(|t| t.used.elapsed() >= wait)
    }

    pub fn open(
        &self,
        id: String,
        cwd: &Path,
        cols: u16,
        rows: u16,
        extra_env: &[(String, String)],
        out: mpsc::UnboundedSender<OutItem>,
    ) -> Result<()> {
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "bash".into());
        self.open_command_with_env(id, &shell, &["-l"], cwd, (cols, rows), extra_env, out)
    }

    pub fn open_command(
        &self,
        id: String,
        program: &str,
        args: &[&str],
        cwd: &Path,
        size: (u16, u16),
        out: mpsc::UnboundedSender<OutItem>,
    ) -> Result<()> {
        self.open_command_with_env(id, program, args, cwd, size, &[], out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_command_with_env(
        &self,
        id: String,
        program: &str,
        args: &[&str],
        cwd: &Path,
        (cols, rows): (u16, u16),
        extra_env: &[(String, String)],
        out: mpsc::UnboundedSender<OutItem>,
    ) -> Result<()> {
        if self.map.lock().unwrap().contains_key(&id) {
            return Ok(());
        }
        let (pty, pts) = pty_process::open()?;
        pty.resize(pty_process::Size::new(rows.max(2), cols.max(2)))?;
        let mut cmd = pty_process::Command::new(program)
            .args(args)
            .current_dir(cwd)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env_remove("CORRA_TOKEN")
            .env_remove("CORRA_TOKEN_FILE")
            .kill_on_drop(true);
        for (k, v) in extra_env {
            cmd = cmd.env(k, v);
        }
        let mut child = cmd.spawn(pts)?;
        let session: Option<i32> = child.id().and_then(|pid| pid.try_into().ok());
        let watched = pty.as_fd().try_clone_to_owned()?;
        let (mut reader, mut writer) = pty.into_split();
        let (tx, mut rx) = mpsc::unbounded_channel::<Cmd>();
        let scrollback: Arc<Mutex<VecDeque<u8>>> = Default::default();
        let close = Arc::new(Notify::new());
        self.map.lock().unwrap().insert(
            id.clone(),
            Term {
                cmds: tx,
                close: close.clone(),
                scrollback: scrollback.clone(),
                pty: watched,
                shell: session,
                used: Instant::now(),
            },
        );
        let sb = scrollback;
        let out2 = out.clone();
        let id2 = id.clone();
        let permits = self.permits.clone();
        let mut reader_task = tokio::spawn(async move {
            let mut buf = vec![0u8; 16 * 1024];
            loop {
                match reader.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        {
                            let mut s = sb.lock().unwrap();
                            s.extend(&buf[..n]);
                            let over = s.len().saturating_sub(SCROLLBACK);
                            s.drain(..over);
                        }
                        let Ok(permit) = permits.clone().acquire_owned().await else {
                            break;
                        };
                        if out2
                            .send((
                                RunnerMsg::TermOutput {
                                    term: id2.clone(),
                                    data: STANDARD.encode(&buf[..n]),
                                },
                                Some(permit),
                            ))
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });
        let map = self.map.clone();
        tokio::spawn(async move {
            let closed = loop {
                let cmd = tokio::select! {
                    () = close.notified() => break true,
                    cmd = rx.recv() => cmd,
                    _ = child.wait() => break false,
                };
                match cmd {
                    Some(Cmd::Input(d)) => tokio::select! {
                        () = close.notified() => break true,
                        written = writer.write_all(&d) => if written.is_err() { break true },
                        _ = child.wait() => break false,
                    },
                    Some(Cmd::Resize(c, r)) => {
                        let _ = writer.resize(pty_process::Size::new(r.max(2), c.max(2)));
                    }
                    None => break true,
                }
            };
            drop(writer);
            if closed
                || tokio::time::timeout(DRAIN_AFTER_EXIT, &mut reader_task)
                    .await
                    .is_err()
            {
                reader_task.abort();
                let _ = reader_task.await;
            }
            map.lock().unwrap().remove(&id);
            if closed
                && tokio::time::timeout(HANG_UP_FOR, child.wait())
                    .await
                    .is_err()
            {
                let _ = child.kill().await;
            }
            if closed && let Some(session) = session {
                hang_up(session);
            }
            let _ = out.send((RunnerMsg::TermExit { term: id }, None));
        });
        Ok(())
    }

    pub fn scrollback(&self, id: &str) -> Result<String> {
        let mut map = self.map.lock().unwrap();
        let t = map
            .get_mut(id)
            .ok_or_else(|| anyhow!("that terminal has closed"))?;
        t.used = Instant::now();
        let s = t.scrollback.lock().unwrap();
        let (a, b) = s.as_slices();
        let mut v = Vec::with_capacity(a.len() + b.len());
        v.extend_from_slice(a);
        v.extend_from_slice(b);
        Ok(STANDARD.encode(v))
    }

    pub fn input(&self, id: &str, data: &str) {
        self.tell(id, Cmd::Input(data.as_bytes().to_vec()));
    }

    pub fn resize(&self, id: &str, cols: u16, rows: u16) {
        self.tell(id, Cmd::Resize(cols, rows));
    }

    fn tell(&self, id: &str, cmd: Cmd) {
        if let Some(t) = self.map.lock().unwrap().get_mut(id) {
            t.used = Instant::now();
            let _ = t.cmds.send(cmd);
        }
    }

    pub fn close(&self, id: &str) {
        if let Some(t) = self.map.lock().unwrap().get(id) {
            t.close.notify_one();
        }
    }
}
