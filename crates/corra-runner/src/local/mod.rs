mod schema;
pub mod socket;
pub mod store;

use std::path::PathBuf;

pub fn default_socket_path() -> PathBuf {
    crate::files::home().join(".corra/local.sock")
}

pub fn default_db_path() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        let xdg = xdg.trim();
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("corra/local.db");
        }
    }
    crate::files::home().join(".local/share/corra/local.db")
}
