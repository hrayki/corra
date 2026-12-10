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

pub fn install_env(
    env: &[(String, String)],
    extra: &[(&str, &Path)],
) -> Result<Vec<(String, String)>> {
    let none = crate::paths::no_mise_config();
    if !none.is_file() {
        if let Some(dir) = none.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&none, "")?;
    }
    let mut out: Vec<(String, String)> = env
        .iter()
        .filter(|(k, _)| k != SYSTEM_CONFIG && k != GLOBAL_CONFIG)
        .cloned()
        .collect();
    out.push((SYSTEM_CONFIG.into(), none.to_string_lossy().to_string()));
    out.push((GLOBAL_CONFIG.into(), none.to_string_lossy().to_string()));
    for (k, v) in extra {
        out.retain(|(name, _)| name != k);
        out.push((k.to_string(), v.to_string_lossy().to_string()));
    }
    Ok(out)
}

pub fn config(tools: &[String]) -> String {
    let mut out = String::from("[tools]\n");
    for t in tools {
        let (name, version) = match t.rfind('@') {
            Some(i) if i > 0 && !t[..i].ends_with(':') && i + 1 < t.len() => (&t[..i], &t[i + 1..]),
            Some(_) | None => (t.as_str(), "latest"),
        };
        out.push_str(&format!("\"{name}\" = \"{version}\"\n"));
    }
    out
}

pub fn configs_in(dir: &Path) -> Vec<PathBuf> {
    MISE_CONFIGS
        .iter()
        .map(|f| dir.join(f))
        .filter(|f| f.is_file())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_become_mise_entries_with_their_versions() {
        let tools: Vec<String> = [
            "go@latest",
            "node",
            "java@temurin-11",
            "github:rust-cross/cargo-zigbuild@latest",
            "npm:@scope/pkg",
            "npm:@other/pkg@1.2",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(
            config(&tools),
            "[tools]\n\"go\" = \"latest\"\n\"node\" = \"latest\"\n\"java\" = \"temurin-11\"\n\"github:rust-cross/cargo-zigbuild\" = \"latest\"\n\"npm:@scope/pkg\" = \"latest\"\n\"npm:@other/pkg\" = \"1.2\"\n"
        );
    }
}
