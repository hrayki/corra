use std::path::PathBuf;

use anyhow::{Context, Result, anyhow};
use clap::{Parser, Subcommand};

const VERSION: &str = match option_env!("CORRA_VERSION") {
    Some(v) => v,
    None => "dev",
};

#[derive(Parser)]
#[command(
    name = "corra-runner",
    version = VERSION,
    about = "Runs Corra's agents on a machine",
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
    #[command(flatten)]
    run: RunArgs,
}

#[derive(clap::Args)]
struct RunArgs {
    #[arg(long, env = "CORRA_HUB")]
    hub: Option<String>,
    #[arg(long, env = "CORRA_TOKEN_FILE")]
    token_file: Option<PathBuf>,
    #[arg(long, help = "This is a cloud machine Corra made")]
    managed: bool,
    #[arg(long)]
    local: bool,
    #[arg(long, env = "CORRA_LOCAL_SOCKET")]
    local_socket: Option<PathBuf>,
    #[arg(long, env = "CORRA_DATA_DIR")]
    data_dir: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Cmd {
    #[command(about = "Pair this computer with a hub, and with --service run it as a user service")]
    Pair(PairArgs),
    #[command(about = "Show, start, stop or restart this computer's runner service")]
    Service {
        #[arg(value_enum)]
        action: ServiceCmd,
        #[arg(long)]
        json: bool,
    },
    #[command(about = "Stop this computer's runner and forget the hub it's paired with")]
    Unpair,
    #[command(
        about = "Start this computer's runner: its service if paired, offline on the local socket if not"
    )]
    Up,
    #[command(
        about = "Print where this runner keeps its socket, local data, token and service unit, as JSON"
    )]
    Paths,
    #[command(about = "Split this whole server into separate machines for projects")]
    Server {
        #[command(subcommand)]
        action: ServerCmd,
    },
}

#[derive(Subcommand)]
enum ServerCmd {
    #[command(about = "Add this server to a hub, with the line the hub shows")]
    Join {
        #[arg(long)]
        hub: String,
        #[arg(long)]
        code: String,
        #[arg(long)]
        name: Option<String>,
    },
    #[command(about = "Serve the hub this server was added to; its systemd service runs this")]
    Run,
    #[command(about = "Delete every machine on this server, their files and Corra's service")]
    Leave,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum ServiceCmd {
    Status,
    Start,
    Stop,
    Restart,
}

#[derive(clap::Args)]
struct PairArgs {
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
    #[arg(long)]
    service: bool,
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

#[tokio::main]
async fn pair(cli: PairArgs) -> Result<()> {
    let hub = cli.hub.trim().trim_end_matches('/').to_string();
    let name = cli.name.or_else(default_hostname);
    let token_path = cli
        .token_file
        .clone()
        .unwrap_or_else(corra_runner::service::default_token_file);
    let mut body = serde_json::json!({
        "code": cli.code.trim(),
        "name": name,
    });
    let computer_id = corra_runner::identity::computer_id()
        .or_else(|| corra_runner::identity::persisted_computer_id(&token_path));
    if let Some(computer_id) = computer_id {
        body["computer_id"] = serde_json::json!(computer_id);
    }
    if let Some(previous) = corra_runner::identity::previous_token_hash(&token_path) {
        body["previous_token_hash"] = serde_json::json!(previous);
    }
    let resp = corra_runner::tls::hub_http_client(None)
        .post(format!("{hub}/pair/machine"))
        .json(&body)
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
    let hub_url = body["hub_url"]
        .as_str()
        .filter(|u| !u.is_empty())
        .unwrap_or(&hub)
        .to_string();
    let service = cli.service && corra_runner::service::serve_hub(&hub_url, &token_path)?;
    if cli.json {
        println!(
            "{}",
            serde_json::json!({
                "machine_id": body["machine_id"],
                "name": body["name"],
                "hub_url": hub_url,
                "token_file": token_path,
                "service": service,
            })
        );
    } else {
        println!(
            "Paired {} with {hub}.",
            body["name"].as_str().unwrap_or("this computer"),
        );
        println!(
            "{}",
            if service {
                "Its runner works in the background and starts again after a restart.".to_string()
            } else if cli.service {
                "Its runner works in the background until you log out or restart.".to_string()
            } else {
                format!(
                    "Start its runner with: corra-runner --hub {hub} --token-file {}",
                    token_path.display()
                )
            }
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
    if args.get(1).map(String::as_str) == Some("grok-token") {
        let path = args
            .get(2)
            .ok_or_else(|| anyhow!("grok-token needs a socket path"))?;
        return corra_runner::agents::grok::token::print(path);
    }
    let cli = Cli::parse();
    match cli.command {
        Some(Cmd::Pair(p)) => return pair(p),
        Some(Cmd::Service { action, json }) => return service(action, json),
        Some(Cmd::Unpair) => return corra_runner::service::unpair(),
        Some(Cmd::Up) => return corra_runner::service::up(),
        Some(Cmd::Paths) => {
            println!(
                "{}",
                serde_json::to_string(&corra_runner::service::paths())?
            );
            return Ok(());
        }
        Some(Cmd::Server { action }) => return server(action),
        None => {}
    }
    let cli = cli.run;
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
async fn server(action: ServerCmd) -> Result<()> {
    if rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .is_err()
    {
        eprintln!("a TLS provider was already installed");
    }
    let usual = match &action {
        ServerCmd::Run => "corra_runner=info",
        ServerCmd::Join { .. } | ServerCmd::Leave => "corra_runner=error",
    };
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| usual.into()),
        )
        .init();
    match action {
        ServerCmd::Join { hub, code, name } => {
            corra_runner::server::join(&hub, &code, name.or_else(default_hostname)).await
        }
        ServerCmd::Run => corra_runner::server::run().await,
        ServerCmd::Leave => corra_runner::server::leave().await,
    }
}

fn service(action: ServiceCmd, json: bool) -> Result<()> {
    use corra_runner::service::{Action, control, status};
    let action = match action {
        ServiceCmd::Status => {
            let st = status();
            if json {
                println!("{}", serde_json::to_string(&st)?);
            } else if st.installed {
                println!("{}", st.detail.unwrap_or_default());
            } else {
                println!("not installed");
            }
            return Ok(());
        }
        ServiceCmd::Start => Action::Start,
        ServiceCmd::Stop => Action::Stop,
        ServiceCmd::Restart => Action::Restart,
    };
    control(action)
}

#[tokio::main]
async fn run(cli: RunArgs) -> Result<()> {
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
        local_socket,
        data_dir: cli.data_dir,
        first_retry: corra_runner::FIRST_RETRY,
        managed: cli.managed,
    })
    .await
}
