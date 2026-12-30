use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::agents::updates::{
    MAX_DOWNLOAD, PART, Places, client, fetch_checked, npm_download, npm_latest, try_binary,
    unpack_one,
};

const MISE_CONFIGS: [&str; 7] = [
    "mise.toml",
    ".mise.toml",
    ".tool-versions",
    ".config/mise.toml",
    ".config/mise/config.toml",
    "mise/config.toml",
    ".mise/config.toml",
];

pub const SYSTEM_CONFIG: &str = "MISE_SYSTEM_CONFIG_FILE";

pub const GLOBAL_CONFIG: &str = "MISE_GLOBAL_CONFIG_FILE";

pub fn session_env(project: Option<corra_proto::ProjectId>) -> Vec<(String, String)> {
    let Some(file) = project
        .map(crate::paths::project_tools)
        .filter(|f| f.is_file())
    else {
        return vec![];
    };
    let mut env = vec![(SYSTEM_CONFIG.into(), file.to_string_lossy().to_string())];
    if let Some(path) = crate::paths::with_mise_shims(std::env::var_os("PATH")) {
        env.push(("PATH".into(), path.to_string_lossy().to_string()));
    }
    env
}

pub fn install_env(env: &[(String, String)], ceiling: &Path) -> Result<Vec<(String, String)>> {
    let none = crate::paths::no_mise_config();
    if !none.is_file() {
        if let Some(dir) = none.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&none, "")?;
    }
    let mut out = without_configs(env);
    out.push((SYSTEM_CONFIG.into(), none.to_string_lossy().to_string()));
    out.push((GLOBAL_CONFIG.into(), none.to_string_lossy().to_string()));
    out.push((
        "MISE_CEILING_PATHS".into(),
        ceiling.to_string_lossy().to_string(),
    ));
    Ok(out)
}

fn without_configs(env: &[(String, String)]) -> Vec<(String, String)> {
    env.iter()
        .filter(|(k, _)| k != SYSTEM_CONFIG && k != GLOBAL_CONFIG)
        .cloned()
        .collect()
}

pub struct ProjectTools {
    now: PathBuf,
    next: PathBuf,
}

impl ProjectTools {
    pub fn begin(project: corra_proto::ProjectId) -> Result<Self> {
        let now = crate::paths::project_tools(project);
        let next = now.with_file_name("mise.next.toml");
        if next.exists() {
            std::fs::remove_file(&next)?;
        }
        Ok(Self { now, next })
    }

    pub fn env(&self, env: &[(String, String)]) -> Vec<(String, String)> {
        let mut out = without_configs(env);
        out.push((
            GLOBAL_CONFIG.into(),
            self.next.to_string_lossy().to_string(),
        ));
        let own = std::env::var_os(GLOBAL_CONFIG).map_or_else(
            || crate::paths::home().join(".config/mise/config.toml"),
            PathBuf::from,
        );
        if own.is_file() {
            out.push((SYSTEM_CONFIG.into(), own.to_string_lossy().to_string()));
        }
        out
    }

    pub fn end(self, ok: bool) -> Result<()> {
        if self.next.is_file() && (ok || !self.now.is_file()) {
            std::fs::rename(&self.next, &self.now)?;
        } else if self.next.is_file() {
            std::fs::remove_file(&self.next)?;
        } else if ok && self.now.is_file() {
            std::fs::remove_file(&self.now)?;
        }
        Ok(())
    }
}

pub async fn ready() -> Result<Option<PathBuf>> {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    if let Some(here) = crate::paths::on_path("mise") {
        return Ok(Some(here));
    }
    if !crate::agents::came_with::on_cloud_machine() {
        return Ok(None);
    }
    install(&Places::here(true)).await.map(Some)
}

async fn install(places: &Places) -> Result<PathBuf> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        a => bail!("mise has no build for {a}"),
    };
    let package = format!("@jdxcode/mise-linux-{arch}");
    let client = client();
    let version = npm_latest(&client, places, &package).await?;
    let from = npm_download(&client, places, &package, &version).await?;
    let to = places.home.join(".local/bin/mise");
    let part = to.with_extension(PART);
    let archive = to.with_extension(format!("tgz.{PART}"));
    tokio::fs::create_dir_all(places.home.join(".local/bin")).await?;
    fetch_checked::<sha2::Sha512>(&client, &from.url, &archive, MAX_DOWNLOAD, &from.sha512).await?;
    unpack_one(&archive, &part, "mise", |p| {
        p == Path::new("package/bin/mise")
    })
    .await?;
    try_binary(&part).await?;
    node_can_start().await;
    tokio::fs::rename(&part, &to).await?;
    Ok(to)
}

async fn node_can_start() {
    const GET: &str = "ldconfig -p | grep -q libatomic.so.1 && exit; \
        a='env DEBIAN_FRONTEND=noninteractive apt-get -qq -o DPkg::Lock::Timeout=120'; [ \"$(id -u)\" = 0 ] || a=\"sudo -n $a\"; \
        $a update && $a install -y --no-install-recommends libatomic1";
    let got = tokio::process::Command::new("sh")
        .args(["-c", GET])
        .env("PATH", system_path())
        .stdin(std::process::Stdio::null())
        .output()
        .await;
    match got {
        Ok(o) if o.status.success() => {}
        Ok(o) => tracing::warn!(
            "couldn't install libatomic1, which Node needs: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ),
        Err(e) => tracing::warn!("couldn't look for libatomic1: {e}"),
    }
}

fn system_path() -> std::ffi::OsString {
    let mut path = std::env::var_os("PATH").unwrap_or_default();
    path.push(":/usr/sbin:/sbin");
    path
}

pub fn configs_in(dir: &Path) -> Vec<PathBuf> {
    MISE_CONFIGS
        .iter()
        .map(|f| dir.join(f))
        .filter(|f| f.is_file())
        .collect()
}
