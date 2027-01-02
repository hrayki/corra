use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use axum::serve::ListenerExt;
use clap::{Parser, Subcommand};
use corra_hub::db::{Db, NewMachine};
use corra_hub::hub::{hash_token, new_token};
use corra_hub::{auth, secrets};
use corra_proto::MachineStatus;

#[derive(Parser)]
#[command(
    name = "corra-hub",
    version = corra_hub::update::VERSION,
    about = "Corra's hub: machines, threads, credentials and tools"
)]
struct Cli {
    #[arg(long, env = "CORRA_DATA", default_value = "./data")]
    data: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    Serve {
        #[arg(long, env = "CORRA_LISTEN")]
        listen: Option<SocketAddr>,
        #[arg(long, env = "CORRA_PUBLIC_URL")]
        public_url: Option<String>,
        #[arg(long, env = "CORRA_DEV_NO_AUTH", default_value_t = false)]
        dev_no_auth: bool,
    },
    Machine {
        #[command(subcommand)]
        cmd: MachineCmd,
    },
    Secret {
        #[command(subcommand)]
        cmd: SecretCmd,
    },
    Device {
        #[command(subcommand)]
        cmd: DeviceCmd,
    },
}

#[derive(Subcommand)]
enum DeviceCmd {
    Add {
        name: String,
        #[arg(long)]
        token_file: PathBuf,
    },
}

#[derive(Subcommand)]
enum SecretCmd {
    Set { name: String },
    Delete { name: String },
    List,
}

#[derive(Subcommand)]
enum MachineCmd {
    Add {
        name: String,
        #[arg(long)]
        token_file: PathBuf,
    },
    List,
}

#[tokio::main]
async fn main() -> Result<()> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    match run().await {
        Err(e) if corra_hub::db::is_newer_database(&e) => {
            tracing::error!("{e:#}");
            std::process::exit(corra_proto::launcher::NEWER_DATABASE);
        }
        r => r,
    }
}

async fn run() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "corra_hub=info".into()),
        )
        .init();
    let cli = Cli::parse();
    corra_hub::private_folder(&cli.data)
        .with_context(|| format!("creating {}", cli.data.display()))?;
    if let Cmd::Serve {
        listen,
        public_url,
        dev_no_auth,
    } = cli.cmd
    {
        return serve(cli.data, listen, public_url, dev_no_auth).await;
    }
    command(&cli.data, cli.cmd).await
}

async fn command(data: &std::path::Path, cmd: Cmd) -> Result<()> {
    let checkpoints =
        match corra_proto::launcher::Storage::from_env().map_err(anyhow::Error::msg)? {
            Some(_) => corra_hub::db::Checkpoints::Litestream,
            None => corra_hub::db::Checkpoints::Sqlite,
        };
    let db = Db::open(&data.join("corra.db"), checkpoints, || {})?;
    match cmd {
        Cmd::Serve { .. } => unreachable!(),
        Cmd::Machine {
            cmd: MachineCmd::Add { name, token_file },
        } => {
            if token_file.exists() {
                bail!("{} already exists", token_file.display());
            }
            let token = new_token("cm");
            let m = db
                .insert_machine(NewMachine {
                    name,
                    provider: "existing".into(),
                    project: None,
                    size: "existing".into(),
                    disk_gb: None,
                    token_hash: hash_token(&token),
                    provider_ref: None,
                    status: MachineStatus::Offline,
                    kind: None,
                })
                .await?;
            write_private(&token_file, &token)?;
            println!(
                "machine {} ({}); its token is in {}",
                m.name,
                m.id,
                token_file.display()
            );
            Ok(())
        }
        Cmd::Secret { cmd } => {
            let secrets = secrets::Secrets::open(db, data).await?;
            match cmd {
                SecretCmd::Set { name } => {
                    let mut value = String::new();
                    std::io::Read::read_to_string(&mut std::io::stdin(), &mut value)?;
                    if value.trim().is_empty() {
                        bail!("give the value on stdin");
                    }
                    secrets.set(&name, value.trim()).await?;
                    println!("saved {name}");
                }
                SecretCmd::Delete { name } => {
                    secrets.delete(&name).await?;
                    println!("deleted {name}");
                }
                SecretCmd::List => {
                    for n in secrets.names().await? {
                        println!("{n}");
                    }
                }
            }
            Ok(())
        }
        Cmd::Device {
            cmd: DeviceCmd::Add { name, token_file },
        } => {
            if token_file.exists() {
                bail!("{} already exists", token_file.display());
            }
            let token = auth::create_device_session(&db, &name).await?;
            write_private(&token_file, &token)?;
            println!("device {name}; its token is in {}", token_file.display());
            Ok(())
        }
        Cmd::Machine {
            cmd: MachineCmd::List,
        } => {
            for m in db.machines().await? {
                println!(
                    "{}  {}  {}  {}",
                    m.id,
                    m.name,
                    m.provider,
                    m.status.as_str()
                );
            }
            Ok(())
        }
    }
}

fn check_public_url(u: &str) -> Result<String> {
    let u = u.trim().trim_end_matches('/').to_string();
    let rest = u
        .strip_prefix("https://")
        .or_else(|| u.strip_prefix("http://"))
        .ok_or_else(|| anyhow::anyhow!("CORRA_PUBLIC_URL must start with https://"))?;
    if rest.is_empty() || rest.contains('/') || rest.contains('?') || rest.contains('#') {
        bail!("CORRA_PUBLIC_URL must be the hub's address alone, like https://corra.example.com");
    }
    Ok(u)
}

fn write_private(path: &std::path::Path, content: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(content.as_bytes())?;
    Ok(())
}

async fn finish_up(hub: &corra_hub::hub::Hub, server: impl Future) {
    let most = std::time::Duration::from_secs(5);
    let _ = tokio::join!(
        tokio::time::timeout(most, server),
        tokio::time::timeout(most, hub.settle_mcp())
    );
}

async fn serve(
    data: PathBuf,
    listen: Option<SocketAddr>,
    public_url: Option<String>,
    dev_no_auth: bool,
) -> Result<()> {
    let listen = match (listen, std::env::var("PORT").ok()) {
        (Some(l), _) => l,
        (None, Some(port)) => format!("0.0.0.0:{}", port.trim())
            .parse()
            .context("PORT must be a port number")?,
        (None, None) => "127.0.0.1:7810".parse()?,
    };
    if dev_no_auth && !listen.ip().is_loopback() {
        bail!("--dev-no-auth only works on a loopback address");
    }
    let public_url = match public_url {
        Some(u) => check_public_url(&u)?,
        None if listen.ip().is_loopback() => format!("http://localhost:{}", listen.port()),
        None => bail!(
            "set CORRA_PUBLIC_URL to the https address the hub is reached at: machines and the apps need it"
        ),
    };
    let storage = corra_hub::storage::from_env()?;
    let listener =
        std::net::TcpListener::bind(listen).with_context(|| format!("listening on {listen}"))?;
    let starting = corra_hub::starting::Starting::default();
    let early = starting.serve(listener.try_clone()?)?;
    if let Some(st) = &storage
        && std::env::var_os(corra_hub::storage::CHILD).is_none()
    {
        let told = [
            ("CORRA_DATA", data.clone().into_os_string()),
            ("CORRA_LISTEN", listen.to_string().into()),
            ("CORRA_PUBLIC_URL", public_url.into()),
            ("CORRA_DEV_NO_AUTH", dev_no_auth.to_string().into()),
        ];
        return corra_hub::storage::run_under_litestream(st.clone(), &data, told, early, &starting)
            .await;
    }
    let holder = storage
        .as_ref()
        .map(|st| corra_hub::storage::hold(st.clone()));
    let built = corra_hub::build_reporting(
        corra_hub::Options {
            data: data.clone(),
            public_url,
            dev_no_auth,
            storage: storage.clone(),
        },
        &starting,
    )
    .await?;
    let app = corra_hub::finish(built.router);
    early.stop().await;
    let listener = tokio::net::TcpListener::from_std(listener)?.tap_io(|connection| {
        if let Err(e) = connection.set_nodelay(true) {
            tracing::debug!("a connection may answer late: {e}");
        }
    });
    starting.done();
    tracing::info!("hub listening on {listen}");
    let hub = built.state.hub.clone();
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let (grace_tx, grace_rx) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        let _ = grace_rx.await;
    })
    .into_future();
    let mut server = std::pin::pin!(server);
    tokio::select! {
        r = &mut server => r?,
        _ = term.recv() => {
            tracing::info!("stopping");
            hub.begin_shutdown();
            let _ = grace_tx.send(());
            finish_up(&hub, server).await;
        }
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("stopping");
            hub.begin_shutdown();
            let _ = grace_tx.send(());
            finish_up(&hub, server).await;
        }
    }
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    if let (Some(st), Some(h)) = (&storage, &holder) {
        corra_hub::storage::hand_over(st, h, &data).await;
    }
    Ok(())
}
