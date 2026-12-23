use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Serialize;

const UNIT: &str = "corra-runner.service";

#[derive(Debug, Serialize)]
pub struct Paths {
    pub socket: PathBuf,
    pub db: PathBuf,
    pub token: PathBuf,
    pub unit: PathBuf,
    pub uploads: PathBuf,
    pub blobs: PathBuf,
}

pub fn paths() -> Paths {
    let socket = std::env::var_os("CORRA_LOCAL_SOCKET")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(crate::local::default_socket_path);
    Paths {
        socket,
        db: crate::local::default_data_dir().join("copy.db"),
        token: default_token_file(),
        unit: crate::files::home().join(".config/systemd/user").join(UNIT),
        uploads: crate::paths::corra_dir().join("uploads"),
        blobs: crate::paths::shelf_dir(),
    }
}

pub fn default_token_file() -> PathBuf {
    crate::files::home().join(".config/corra/token")
}

#[derive(Debug, Serialize)]
pub struct Status {
    pub installed: bool,
    pub running: bool,
    pub detail: Option<String>,
}

fn systemctl(args: &[&str]) -> Result<String> {
    let out = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .output()
        .context("running systemctl --user")?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!(
            "systemctl --user {} failed: {}",
            args.join(" "),
            if stderr.is_empty() { &stdout } else { &stderr }
        );
    }
    Ok(stdout)
}

pub fn status() -> Status {
    if !paths().unit.exists() {
        return Status {
            installed: false,
            running: false,
            detail: None,
        };
    }
    let detail = Command::new("systemctl")
        .args(["--user", "is-active", UNIT])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    Status {
        installed: true,
        running: detail == "active",
        detail: Some(if detail.is_empty() {
            "inactive".into()
        } else {
            detail
        }),
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Action {
    Start,
    Stop,
    Restart,
}

pub fn control(action: Action) -> Result<()> {
    if !paths().unit.exists() {
        bail!("this computer's runner isn't installed as a service; pair it first");
    }
    let verb = match action {
        Action::Start => "start",
        Action::Stop => "stop",
        Action::Restart => "restart",
    };
    systemctl(&[verb, UNIT]).map(|_| ())
}

fn quote(arg: &str) -> String {
    if arg
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_./:@=-".contains(c))
    {
        return arg.to_string();
    }
    format!("\"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn render_unit(exe: &Path, hub: &str, token_file: &Path, socket: &Path) -> String {
    let exec = [
        exe.to_string_lossy().as_ref(),
        "--hub",
        hub,
        "--token-file",
        token_file.to_string_lossy().as_ref(),
        "--local-socket",
        socket.to_string_lossy().as_ref(),
    ]
    .map(quote)
    .join(" ");
    format!(
        "[Unit]\nDescription=Corra local runner daemon\nAfter=network-online.target\nWants=network-online.target\n\n\
         [Service]\nType=simple\nExecStart={exec}\nRestart=always\nRestartSec=2\nKillMode=process\n\n\
         [Install]\nWantedBy=default.target\n"
    )
}

fn install(hub: &str, token_file: &Path, socket: &Path) -> Result<bool> {
    let unit = paths().unit;
    if let Some(dir) = unit.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let exe = std::env::current_exe().context("finding this runner's binary")?;
    std::fs::write(&unit, render_unit(&exe, hub, token_file, socket))
        .with_context(|| format!("writing {}", unit.display()))?;
    let started = systemctl(&["daemon-reload"])
        .and_then(|_| systemctl(&["enable", UNIT]))
        .and_then(|_| systemctl(&["restart", UNIT]));
    if let Err(e) = &started {
        eprintln!("couldn't run the runner as a service, so it runs until you log out: {e:#}");
        std::fs::remove_file(&unit).with_context(|| format!("removing {}", unit.display()))?;
    }
    Ok(started.is_ok())
}

fn spawn_detached(args: &[&str]) -> Result<()> {
    let exe = std::env::current_exe().context("finding this runner's binary")?;
    Command::new(exe)
        .args(args)
        .env_remove("CORRA_HUB")
        .env_remove("CORRA_TOKEN")
        .env_remove("CORRA_TOKEN_FILE")
        .env_remove("CORRA_LOCAL_SOCKET")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .context("starting the runner")?;
    Ok(())
}

pub fn offline_runner(args: &[String], socket: &Path) -> bool {
    let Some(bin) = args.first() else {
        return false;
    };
    if Path::new(bin).file_name().and_then(|n| n.to_str()) != Some("corra-runner") {
        return false;
    }
    let socket = socket.to_string_lossy();
    let rest = &args[1..];
    if rest.iter().any(|a| a == "--hub" || a.starts_with("--hub=")) {
        return false;
    }
    rest.iter().enumerate().any(|(i, a)| {
        a.strip_prefix("--local-socket=") == Some(socket.as_ref())
            || (a == "--local-socket" && rest.get(i + 1).map(String::as_str) == Some(&socket))
            || (a == "--local" && socket == crate::local::default_socket_path().to_string_lossy())
    })
}

fn offline_pids(socket: &Path) -> Vec<i32> {
    let me = std::process::id() as i32;
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return vec![];
    };
    dir.flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
        .filter(|pid| *pid != me)
        .filter(|pid| {
            let Ok(raw) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
                return false;
            };
            let args: Vec<String> = raw
                .split(|b| *b == 0)
                .filter(|a| !a.is_empty())
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .collect();
            offline_runner(&args, socket)
        })
        .collect()
}

fn stop_offline(socket: &Path) {
    let pids = offline_pids(socket);
    let alive = |pid: i32| unsafe { libc::kill(pid, 0) } == 0;
    for pid in &pids {
        unsafe { libc::kill(*pid, libc::SIGTERM) };
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while pids.iter().any(|p| alive(*p)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    for pid in pids.iter().filter(|p| alive(**p)) {
        unsafe { libc::kill(*pid, libc::SIGKILL) };
    }
}

pub fn up() -> Result<()> {
    let st = status();
    if st.installed {
        if !st.running {
            control(Action::Start)?;
        }
        return Ok(());
    }
    let socket = paths().socket;
    if let Some(dir) = socket.parent() {
        std::fs::create_dir_all(dir)?;
    }
    spawn_detached(&["--local-socket", &socket.to_string_lossy()])
}

pub fn unpair() -> Result<()> {
    let p = paths();
    let gone = |file: &Path| match std::fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("removing {}", file.display()))
        }
        _ => Ok(()),
    };
    if p.unit.exists() {
        systemctl(&["disable", "--now", UNIT])?;
        gone(&p.unit)?;
        systemctl(&["daemon-reload"])?;
    }
    gone(&default_token_file())?;
    println!(
        "This computer no longer runs Corra's runner. Its projects, and ~/.corra with the agents and worktrees, are still here."
    );
    Ok(())
}

pub fn serve_hub(hub: &str, token_file: &Path) -> Result<bool> {
    let socket = paths().socket;
    stop_offline(&socket);
    if install(hub, token_file, &socket)? {
        return Ok(true);
    }
    spawn_detached(&[
        "--hub",
        hub,
        "--token-file",
        &token_file.to_string_lossy(),
        "--local-socket",
        &socket.to_string_lossy(),
    ])?;
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    #[test]
    fn only_offline_runners_on_this_socket_are_stopped() {
        let sock = Path::new("/run/user/1000/runner.sock");
        let is = |line: &str| offline_runner(&args(line), sock);
        assert!(is(
            "/home/a/.local/bin/corra-runner --local-socket /run/user/1000/runner.sock"
        ));
        assert!(is("corra-runner --local-socket=/run/user/1000/runner.sock"));
        assert!(!is(
            "corra-runner --hub https://h --token-file t --local-socket /run/user/1000/runner.sock"
        ));
        assert!(!is("corra-runner --local-socket /tmp/other.sock"));
        assert!(!is(
            "corra-runner --local-socket /run/user/1000/runner.sock.bak"
        ));
        assert!(!is(
            "/usr/bin/vim --local-socket /run/user/1000/runner.sock"
        ));
    }

    #[test]
    fn the_unit_quotes_paths_with_spaces() {
        let unit = render_unit(
            Path::new("/home/a b/bin/corra-runner"),
            "https://hub.example",
            Path::new("/home/a b/token"),
            Path::new("/home/a b/runner.sock"),
        );
        assert!(unit.contains(
            "ExecStart=\"/home/a b/bin/corra-runner\" --hub https://hub.example --token-file \"/home/a b/token\" --local-socket \"/home/a b/runner.sock\"\n"
        ));
    }
}
