use std::path::{Path, PathBuf};

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub fn expand(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        return home().join(rest);
    }
    if path == "~" {
        return home();
    }
    PathBuf::from(path)
}

pub fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

pub fn setup_dir(project: corra_proto::ProjectId) -> PathBuf {
    corra_dir().join("setup").join(project.to_string())
}

pub fn setup_state(project: corra_proto::ProjectId) -> PathBuf {
    setup_dir(project).join("state.json")
}

pub fn setup_script(project: corra_proto::ProjectId) -> PathBuf {
    setup_dir(project).join("setup.sh")
}

pub fn project_tools(project: corra_proto::ProjectId) -> PathBuf {
    setup_dir(project).join("mise.toml")
}

pub fn no_mise_config() -> PathBuf {
    corra_dir().join("setup/none.toml")
}

pub fn mise_shims() -> PathBuf {
    std::env::var_os("MISE_DATA_DIR")
        .map_or_else(|| home().join(".local/share/mise"), PathBuf::from)
        .join("shims")
}

pub fn with_mise_shims(path: Option<std::ffi::OsString>) -> Option<std::ffi::OsString> {
    let shims = mise_shims();
    let path = path.unwrap_or_default();
    if std::env::split_paths(&path).any(|p| p == shims) {
        return Some(path);
    }
    std::env::join_paths(std::iter::once(shims).chain(std::env::split_paths(&path))).ok()
}

pub fn upload_dir(thread: corra_proto::ThreadId) -> PathBuf {
    corra_dir().join("uploads").join(thread.to_string())
}

pub fn shelf_dir() -> PathBuf {
    corra_dir().join("blobs")
}

pub fn agent_token_socket() -> PathBuf {
    corra_dir().join("agent-token.sock")
}

pub fn corra_dir() -> PathBuf {
    corra_dir_in(&home())
}

pub fn corra_dir_in(home: &std::path::Path) -> PathBuf {
    home.join(".corra")
}

pub fn worktree(name: &str) -> anyhow::Result<PathBuf> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        anyhow::bail!("a worktree's name is letters, digits and '-', not {name:?}");
    }
    Ok(corra_dir().join("worktrees").join(name))
}

pub fn gh_config() -> PathBuf {
    corra_dir().join("gh")
}

pub fn shared_folder() -> PathBuf {
    corra_dir().join("agents")
}

pub fn shared_skills() -> PathBuf {
    shared_folder().join(".claude/skills")
}

pub fn scrcpy_server(version: &str) -> PathBuf {
    corra_dir().join(format!("scrcpy-server-v{version}"))
}

pub(crate) fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub(crate) fn private_file(path: &Path) -> std::io::Result<()> {
    if path.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

pub(crate) fn private_db(path: &Path) -> std::io::Result<()> {
    if !path.exists() {
        let mut opts = std::fs::OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(path) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    private_file(path)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        private_file(&PathBuf::from(name))?;
    }
    Ok(())
}
