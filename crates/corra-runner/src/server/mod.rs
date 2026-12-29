use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use corra_proto::{HubToServer, MachineId, ServerFacts, ServerToHub, ServerWork};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const SCRIPT: &str = include_str!("server.sh");
const UNIT: &str = "corra-server.service";
const PROGRAM: &str = "/usr/local/libexec/corra/corra-runner";
const REPAIR_EVERY: Duration = Duration::from_secs(10);
const FACTS_EVERY: Duration = Duration::from_secs(60);
const SILENT_FOR: Duration = Duration::from_secs(60);
const CHECK_TAKES: Duration = Duration::from_secs(60);
const PING_EVERY: Duration = Duration::from_secs(20);
const SLOWEST_RETRY: Duration = Duration::from_secs(30);
const UPDATE_AGAIN: Duration = Duration::from_secs(10 * 60);

fn home() -> PathBuf {
    PathBuf::from("/etc/corra-server")
}

fn unit_path() -> PathBuf {
    Path::new("/etc/systemd/system").join(UNIT)
}

fn unit(exe: &Path) -> String {
    format!(
        "[Unit]\nDescription=Corra server: machines for your projects\nAfter=network-online.target\nWants=network-online.target\nStartLimitIntervalSec=0\n\n\
         [Service]\nEnvironment=HOME=/root\nExecStart={} server run\nRestart=always\nRestartSec=3\nOOMScoreAdjust=-900\nKillMode=process\n\n\
         [Install]\nWantedBy=multi-user.target\n",
        exe.display()
    )
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)
}

struct Ran {
    out: String,
    err: String,
    ok: bool,
}

async fn script(
    args: &[&str],
    input: &str,
    mut said: impl FnMut(&str) + Send,
) -> std::io::Result<Ran> {
    let mut child = tokio::process::Command::new("bash")
        .args(["-c", SCRIPT, "corra-server"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let (mut stdin, stdout, stderr) =
        match (child.stdin.take(), child.stdout.take(), child.stderr.take()) {
            (Some(i), Some(o), Some(e)) => (i, o, e),
            _ => return Err(std::io::Error::other("the script has no pipes")),
        };
    stdin.write_all(input.as_bytes()).await?;
    drop(stdin);
    let errors = tokio::spawn(async move {
        let mut text = String::new();
        BufReader::new(stderr)
            .read_to_string(&mut text)
            .await
            .map(|_| text)
    });
    let mut out = String::new();
    let mut lines = BufReader::new(stdout).lines();
    while let Some(line) = lines.next_line().await? {
        said(&line);
        out.push_str(&line);
        out.push('\n');
    }
    let status = child.wait().await?;
    let err = errors.await.map_err(std::io::Error::other)??;
    Ok(Ran {
        out,
        err,
        ok: status.success(),
    })
}

fn last_words(ran: &Ran) -> String {
    let words = |s: &str| {
        s.lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(String::from)
    };
    words(&ran.err)
        .or_else(|| words(&ran.out))
        .unwrap_or_else(|| "it failed without saying why".into())
}

async fn done(args: &[&str], input: &str) -> Result<String> {
    let ran = script(args, input, |_| {})
        .await
        .with_context(|| format!("running {}", args.join(" ")))?;
    if !ran.ok {
        tracing::warn!(step = args[0], "{}", ran.err.trim());
        bail!(last_words(&ran));
    }
    Ok(ran.out)
}

fn facts_from(text: &str) -> ServerFacts {
    let fields: HashMap<&str, &str> = text.lines().filter_map(|l| l.split_once('=')).collect();
    let number = |k: &str| fields.get(k).and_then(|v| v.parse().ok()).unwrap_or(0);
    ServerFacts {
        os: fields.get("os").copied().unwrap_or("Linux").to_string(),
        cpus: number("cpus") as u32,
        memory_mb: number("memory_mb"),
        disk_mb: number("disk_mb"),
        disk_free_mb: number("disk_free_mb"),
    }
}

enum Checked {
    Network,
    Facts(Result<ServerFacts>),
}

async fn in_time<T>(check: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(CHECK_TAKES, check)
        .await
        .map_err(|_| anyhow!("it took over {} s", CHECK_TAKES.as_secs()))?
}

async fn facts() -> Result<ServerFacts> {
    Ok(facts_from(&done(&["facts"], "").await?))
}

pub async fn join(hub: &str, code: &str, name: Option<String>) -> Result<()> {
    let hub = hub.trim().trim_end_matches('/');
    done(&["check"], "").await?;
    println!("Installing LXC with this server's package manager");
    let installed = script(&["packages"], "", |_| {}).await?;
    if !installed.ok {
        bail!("{}", last_words(&installed));
    }
    done(&["setup"], "").await?;
    let answer = crate::tls::hub_http_client(Some(Duration::from_secs(60)))
        .post(format!("{hub}/server/join"))
        .json(&serde_json::json!({ "code": code.trim(), "name": name }))
        .send()
        .await
        .with_context(|| format!("reaching {hub}"))?;
    let status = answer.status();
    let body: serde_json::Value = answer.json().await.context("reading the hub's answer")?;
    let Some(token) = body["token"].as_str().filter(|_| status.is_success()) else {
        bail!(
            "{}",
            body["error"]
                .as_str()
                .unwrap_or("the hub refused this server")
        );
    };
    let home = home();
    corra_host::private::dir(&home)?;
    let address = body["hub_url"]
        .as_str()
        .filter(|u| !u.is_empty())
        .unwrap_or(hub);
    std::fs::write(home.join("hub"), address)?;
    write_private(&home.join("token"), token.as_bytes())?;
    std::fs::write(unit_path(), unit(&std::env::current_exe()?))?;
    for args in [
        vec!["daemon-reload"],
        vec!["enable", UNIT],
        vec!["restart", UNIT],
    ] {
        let ok = tokio::process::Command::new("systemctl")
            .args(&args)
            .status()
            .await?;
        if !ok.success() {
            bail!("systemctl {} failed", args.join(" "));
        }
    }
    println!("Added to Corra. Projects can now run here; pick this server on a project's page.");
    Ok(())
}

pub async fn leave() -> Result<()> {
    systemctl(&["stop", UNIT])?;
    done(&["remove"], "").await?;
    forget()?;
    println!("Removed this server's machines and Corra's service.");
    Ok(())
}

fn systemctl(args: &[&str]) -> Result<()> {
    let status = std::process::Command::new("systemctl")
        .args(args)
        .stderr(Stdio::null())
        .status()?;
    tracing::info!("systemctl {}: {status}", args.join(" "));
    Ok(())
}

fn forget() -> Result<()> {
    systemctl(&["disable", UNIT])?;
    let program = Path::new(PROGRAM);
    for path in [
        unit_path(),
        home().join("token"),
        home().join("hub"),
        program.to_path_buf(),
    ] {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("removing {}", path.display())),
        }
    }
    for folder in [Some(home().as_path()), program.parent()]
        .into_iter()
        .flatten()
    {
        if let Err(e) = std::fs::remove_dir(folder) {
            tracing::info!("left {}: {e}", folder.display());
        }
    }
    systemctl(&["stop", "--no-block", UNIT])
}

type Tx = mpsc::UnboundedSender<ServerToHub>;

#[derive(Clone, Default)]
struct Turns {
    machines: Arc<Mutex<HashMap<MachineId, Arc<tokio::sync::Mutex<()>>>>>,
    working: Arc<()>,
}

impl Turns {
    fn idle(&self) -> bool {
        Arc::strong_count(&self.working) == 1
    }

    fn of(&self, machine: MachineId) -> Arc<tokio::sync::Mutex<()>> {
        self.machines
            .lock()
            .unwrap()
            .entry(machine)
            .or_default()
            .clone()
    }
}

async fn prepare(base: &corra_proto::BaseSystem) -> Result<String> {
    let file = std::env::temp_dir().join(format!("corra-base-{}.sh", corra_proto::new_id()));
    write_private(&file, base.script.as_bytes())?;
    let path = file.to_string_lossy().into_owned();
    let built = done(&["base", &base.key, &path], "").await;
    std::fs::remove_file(&file)?;
    built.context("the base system couldn't be prepared")
}

async fn make(
    machine: MachineId,
    hostname: &str,
    base: &corra_proto::BaseSystem,
    tx: &Tx,
) -> Result<String> {
    let tell = |text: &str| {
        let stage = ServerToHub::Stage {
            machine,
            text: text.into(),
        };
        if tx.send(stage).is_err() {
            tracing::debug!("the hub went away while a machine was made");
        }
    };
    tell("Preparing the base system. The first machine on a server takes about 2 minutes…");
    prepare(base).await?;
    tell("Making the machine…");
    done(&["make", &machine.to_string(), &base.key, hostname], "").await
}

async fn work(work: ServerWork, turns: &Turns, tx: &Tx) -> Result<String> {
    let machine = match &work {
        ServerWork::Make { machine, .. }
        | ServerWork::Start { machine, .. }
        | ServerWork::Pause { machine }
        | ServerWork::Delete { machine }
        | ServerWork::State { machine } => *machine,
        ServerWork::Prepare { base } => return prepare(base).await,
        ServerWork::Leave => {
            done(&["remove"], "").await?;
            return Ok(String::new());
        }
    };
    let turn = turns.of(machine);
    let _one = turn.lock().await;
    let id = machine.to_string();
    match work {
        ServerWork::Make { hostname, base, .. } => make(machine, &hostname, &base, tx).await,
        ServerWork::Start { env, .. } => {
            let env: String = env.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
            done(&["start", &id], &env).await
        }
        ServerWork::Pause { .. } => done(&["pause", &id], "").await,
        ServerWork::Delete { .. } => done(&["delete", &id], "").await,
        ServerWork::State { .. } => done(&["show", &id], "").await,
        ServerWork::Prepare { .. } | ServerWork::Leave => Ok(String::new()),
    }
}

struct Newer {
    build: String,
    from: tokio::time::Instant,
}

async fn update(hub: &str, token: &str, newer: &mut Newer) -> Result<()> {
    match crate::update::fetch(hub, token, &newer.build).await {
        Ok(next) => Err(crate::update::switch(next)),
        Err(e) => {
            newer.from = tokio::time::Instant::now() + UPDATE_AGAIN;
            tracing::warn!("couldn't update to the hub's version, so this one goes on: {e:#}");
            Ok(())
        }
    }
}

fn take(msg: HubToServer, build: Option<&str>, turns: &Turns, tx: &Tx) -> Option<String> {
    match msg {
        HubToServer::Welcome { runner } => runner.filter(|r| Some(r.as_str()) != build),
        HubToServer::Work { id, work: asked } => {
            let (machines, tx) = (turns.machines.clone(), tx.clone());
            let leaving = asked == ServerWork::Leave;
            let working = turns.working.clone();
            tokio::spawn(async move {
                let _working = working;
                let turns = Turns {
                    machines,
                    working: Arc::default(),
                };
                let answer = match work(asked, &turns, &tx).await {
                    Ok(out) => ServerToHub::Done {
                        id,
                        out: Some(out.trim().to_string()),
                        err: None,
                    },
                    Err(e) => ServerToHub::Done {
                        id,
                        out: None,
                        err: Some(format!("{e:#}")),
                    },
                };
                if tx.send(answer).is_err() {
                    tracing::debug!("the hub went away before an answer");
                }
                if leaving {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    if let Err(e) = forget() {
                        tracing::warn!("couldn't remove this server's service: {e:#}");
                    }
                }
            });
            None
        }
    }
}

fn socket_url(hub: &str) -> String {
    let base = hub.trim_end_matches('/');
    let base = match (base.strip_prefix("https://"), base.strip_prefix("http://")) {
        (Some(rest), _) => format!("wss://{rest}"),
        (_, Some(rest)) => format!("ws://{rest}"),
        (None, None) => base.to_string(),
    };
    format!("{base}/server")
}

async fn serve(hub: &str, token: &str, build: Option<&str>, turns: &Turns) -> Result<()> {
    let mut req = socket_url(hub).into_client_request()?;
    req.headers_mut()
        .insert("authorization", format!("Bearer {token}").parse()?);
    let connecting = tokio_tungstenite::connect_async_tls_with_config(
        req,
        None,
        true,
        Some(crate::tls::hub_ws_connector()),
    );
    let (ws, _) = tokio::time::timeout(Duration::from_secs(20), connecting)
        .await
        .map_err(|_| anyhow!("the hub didn't answer"))??;
    let (mut sink, mut stream) = ws.split();
    let hello = ServerToHub::Hello {
        build: build.map(String::from),
        facts: facts().await?,
    };
    sink.send(Message::Text(serde_json::to_string(&hello)?.into()))
        .await?;
    tracing::info!("connected to {hub}");
    let (tx, mut rx) = mpsc::unbounded_channel::<ServerToHub>();
    let mut ping = tokio::time::interval(PING_EVERY);
    let mut heard_at = tokio::time::Instant::now();
    let mut repair = tokio::time::interval(REPAIR_EVERY);
    let mut news = tokio::time::interval(FACTS_EVERY);
    news.reset();
    let mut newer: Option<Newer> = None;
    let mut checks = tokio::task::JoinSet::new();
    let mut repaired = true;
    loop {
        if turns.idle()
            && let Some(newer) = newer
                .as_mut()
                .filter(|n| n.from <= tokio::time::Instant::now())
        {
            update(hub, token, newer).await?;
        }
        tokio::select! {
            _ = tokio::time::sleep_until(heard_at + SILENT_FOR) => bail!("the hub went silent"),
            msg = stream.next() => {
                heard_at = tokio::time::Instant::now();
                match msg {
                    Some(Ok(Message::Text(text))) => match serde_json::from_str(&text) {
                        Ok(msg) => {
                            if let Some(build) = take(msg, build, turns, &tx) {
                                newer = Some(Newer { build, from: heard_at });
                            }
                        }
                        Err(e) => tracing::warn!("couldn't read a message from the hub: {e}"),
                    },
                    Some(Ok(Message::Close(_))) | None => bail!("the hub closed the connection"),
                    Some(Ok(_)) => {}
                    Some(Err(e)) => return Err(e.into()),
                }
            }
            Some(msg) = rx.recv() => {
                sink.send(Message::Text(serde_json::to_string(&msg)?.into())).await?;
            }
            _ = ping.tick() => sink.send(Message::Ping(Default::default())).await?,
            _ = repair.tick(), if repaired => {
                repaired = false;
                checks.spawn(async {
                    if let Err(e) = in_time(done(&["network"], "")).await {
                        tracing::warn!("couldn't check the machines' network: {e:#}");
                    }
                    Checked::Network
                });
            }
            _ = news.tick() => {
                checks.spawn(async { Checked::Facts(in_time(facts()).await) });
            }
            Some(checked) = checks.join_next() => match checked? {
                Checked::Network => repaired = true,
                Checked::Facts(Ok(facts)) => {
                    let msg = ServerToHub::Facts { facts };
                    sink.send(Message::Text(serde_json::to_string(&msg)?.into())).await?;
                }
                Checked::Facts(Err(e)) => tracing::warn!("couldn't read this server's facts: {e:#}"),
            },
        }
    }
}

pub async fn run() -> Result<()> {
    let read = |name: &str| -> Result<String> {
        let path = home().join(name);
        let text = std::fs::read_to_string(&path).with_context(|| {
            format!(
                "reading {}; add this server from Corra first",
                path.display()
            )
        })?;
        Ok(text.trim().to_string())
    };
    let (hub, token) = (read("hub")?, read("token")?);
    let build = crate::update::own_build();
    let turns = Turns::default();
    done(&["setup"], "").await?;
    let mut wait = crate::FIRST_RETRY;
    loop {
        let began = tokio::time::Instant::now();
        if let Err(e) = serve(&hub, &token, build.as_deref(), &turns).await {
            tracing::warn!("not connected to the hub: {e:#}");
        }
        if began.elapsed() > SILENT_FOR {
            wait = crate::FIRST_RETRY;
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(SLOWEST_RETRY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_machine_name_that_is_not_an_id_never_reaches_a_path() {
        for name in ["../../etc", "", "11111111-1111-4111-8111-11111111111/"] {
            let ran = script(&["delete", name], "", |_| {}).await.unwrap();
            assert!(!ran.ok, "{name} was taken");
        }
    }
}
