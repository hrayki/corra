use std::path::PathBuf;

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

pub fn setup_state(project: &str) -> PathBuf {
    home().join(".corra/setup").join(format!("{project}.json"))
}

pub fn setup_script(project: &str) -> PathBuf {
    home().join(".corra/setup").join(format!("{project}.sh"))
}

pub fn mise_tools(project: &str) -> PathBuf {
    home()
        .join(".config/mise/conf.d")
        .join(format!("corra-{project}.toml"))
}

pub fn upload_dir(thread: corra_proto::ThreadId) -> PathBuf {
    home().join(".corra/uploads").join(thread.to_string())
}

pub fn corra_dir() -> PathBuf {
    home().join(".corra")
}

pub fn shared_folder() -> PathBuf {
    corra_dir().join("agents")
}

pub fn shared_skills() -> PathBuf {
    shared_folder().join(".claude/skills")
}
