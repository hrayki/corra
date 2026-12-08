use std::path::PathBuf;

use anyhow::{Context, Result, anyhow};
use clap::Parser;

#[derive(Parser)]
#[command(
    name = "corra-runner",
    version,
    about = "Runs corra's agents on a machine"
)]
struct Cli {
    #[arg(long, env = "CORRA_HUB")]
    hub: Option<String>,
    #[arg(long, env = "CORRA_TOKEN_FILE")]
    token_file: Option<PathBuf>,
    #[arg(long)]
    local: bool,
    #[arg(long, env = "CORRA_LOCAL_SOCKET")]
    local_socket: Option<PathBuf>,
    #[arg(long, env = "CORRA_LOCAL_DB")]
    local_db: Option<PathBuf>,
}

#[derive(Parser)]
#[command(name = "corra-runner pair")]
struct PairCli {
    #[arg(long, env = "CORRA_HUB")]
    hub: String,
    #[arg(long)]
    code: String,
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    token_file: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

fn default_hostname() -> Option<String> {
    if let Ok(h) = std::fs::read_to_string("/etc/hostname") {
        let h = h.trim();
        if !h.is_empty() {
            return Some(h.to_string());
        }
    }
    std::env::var("HOSTNAME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn default_token_file() -> PathBuf {
    corra_runner::files::home().join(".config/corra/token")
}

#[tokio::main]
async fn pair(cli: PairCli) -> Result<()> {
    let hub = cli.hub.trim().trim_end_matches('/').to_string();
    let name = cli.name.or_else(default_hostname);
    let resp = corra_runner::tls::hub_http_client(None)
        .post(format!("{hub}/pair/machine"))
        .json(&serde_json::json!({
            "code": cli.code.trim(),
            "name": name,
        }))
        .send()
        .await
        .with_context(|| format!("reaching {hub}/pair/machine"))?;
    let status = resp.status();
    let body: serde_json::Value = resp.json().await.context("reading pair response")?;
    if !status.is_success() {
        let msg = body["error"].as_str().unwrap_or("pairing failed");
        anyhow::bail!("{msg}");
    }
    let token = body["token"]
        .as_str()
        .ok_or_else(|| anyhow!("missing token in pair response"))?;
    let token_path = cli.token_file.unwrap_or_else(default_token_file);
    if let Some(parent) = token_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&token_path)?;
        f.write_all(token.as_bytes())?;
    }
    #[cfg(not(unix))]
    std::fs::write(&token_path, token)?;
    if cli.json {
        println!(
            "{}",
            serde_json::json!({
                "machine_id": body["machine_id"],
                "name": body["name"],
                "hub_url": body["hub_url"],
                "token_file": token_path,
            })
        );
    } else {
        println!(
            "Paired {} ({}) with {}. Token saved to {}.",
            body["name"].as_str().unwrap_or("computer"),
            body["machine_id"].as_str().unwrap_or(""),
            hub,
            token_path.display()
        );
        println!(
            "Run: corra-runner --hub {} --token-file {}",
            hub,
            token_path.display()
        );
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("mcp-bridge") {
        let path = args
            .get(2)
            .ok_or_else(|| anyhow!("mcp-bridge needs a socket path"))?;
        return tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(corra_runner::agents::mcp::bridge(path));
    }
    if args.get(1).map(String::as_str) == Some("pair") {
        let pair_args = std::iter::once(args[0].clone()).chain(args.into_iter().skip(2));
        let cli = PairCli::parse_from(pair_args);
        return pair(cli);
    }
    let cli = Cli::parse();
    #[cfg(target_os = "linux")]
    if std::env::var_os(corra_runner::reaper::CHILD_ENV).is_none() {
        let mut cmd = std::process::Command::new(std::env::current_exe()?);
        cmd.args(std::env::args_os().skip(1))
            .env(corra_runner::reaper::CHILD_ENV, "1");
        std::process::exit(corra_runner::reaper::supervise(cmd)?);
    }
    run(cli)
}

#[tokio::main]
async fn run(cli: Cli) -> Result<()> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "corra_runner=info".into()),
        )
        .init();
    let local_socket = cli
        .local_socket
        .or_else(|| cli.local.then(corra_runner::local::default_socket_path));
    let hub = cli.hub.unwrap_or_default();
    let token = if hub.trim().is_empty() {
        if local_socket.is_none() {
            return Err(anyhow!("set --hub or run with --local / --local-socket"));
        }
        String::new()
    } else {
        match (&cli.token_file, std::env::var("CORRA_TOKEN")) {
            (Some(p), _) => std::fs::read_to_string(p)
                .with_context(|| format!("reading {}", p.display()))?
                .trim()
                .to_string(),
            (None, Ok(t)) => t,
            (None, Err(_)) => return Err(anyhow!("set --token-file or CORRA_TOKEN")),
        }
    };
    corra_runner::run(corra_runner::Options {
        hub,
        token,
        sync: true,
        update: true,
        connected: None,
        local_socket,
        local_db: cli.local_db,
    })
    .await
}
