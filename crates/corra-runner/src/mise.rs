use std::path::{Path, PathBuf};

use anyhow::Result;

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

pub fn configs_in(dir: &Path) -> Vec<PathBuf> {
    MISE_CONFIGS
        .iter()
        .map(|f| dir.join(f))
        .filter(|f| f.is_file())
        .collect()
}
