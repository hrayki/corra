pub(crate) mod old;
pub mod queue;
pub mod socket;
pub mod state;

use std::path::PathBuf;

pub fn default_socket_path() -> PathBuf {
    crate::files::home().join(".corra/local.sock")
}

pub fn default_data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("CORRA_DATA_DIR") {
        let dir = dir.trim();
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        let xdg = xdg.trim();
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("corra");
        }
    }
    crate::files::home().join(".local/share/corra")
}
