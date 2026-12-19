use sha2::{Digest, Sha256};

pub fn machine_key() -> Option<String> {
    machine_id().and_then(|id| hashed(&id))
}

fn hashed(id: &str) -> Option<String> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    let digest = Sha256::digest(id.as_bytes());
    Some(digest.iter().map(|b| format!("{b:02x}")).collect())
}

fn nonempty(raw: String) -> Option<String> {
    let raw = raw.trim();
    (!raw.is_empty()).then(|| raw.to_string())
}

#[cfg(target_os = "linux")]
fn machine_id() -> Option<String> {
    [
        "/etc/machine-id",
        "/var/lib/dbus/machine-id",
        "/sys/class/dmi/id/product_uuid",
        "/etc/hostname",
    ]
    .into_iter()
    .find_map(|path| std::fs::read_to_string(path).ok().and_then(nonempty))
    .or_else(|| std::env::var("HOSTNAME").ok().and_then(nonempty))
}

#[cfg(target_os = "macos")]
fn machine_id() -> Option<String> {
    let platform = std::process::Command::new("ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()
        .ok()
        .and_then(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .find_map(|line| {
                    let (_, value) = line.split_once("IOPlatformUUID")?;
                    let (_, value) = value.split_once('=')?;
                    nonempty(value.trim().trim_matches('"').to_string())
                })
        });
    platform.or_else(|| {
        std::process::Command::new("hostname")
            .output()
            .ok()
            .and_then(|out| nonempty(String::from_utf8_lossy(&out.stdout).into_owned()))
    })
}

#[cfg(target_os = "windows")]
fn machine_id() -> Option<String> {
    let registered = std::process::Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Cryptography",
            "/v",
            "MachineGuid",
        ])
        .output()
        .ok()
        .and_then(|out| {
            if !out.status.success() {
                return None;
            }
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .find(|line| line.contains("MachineGuid"))
                .and_then(|line| line.split_whitespace().last())
                .and_then(|value| nonempty(value.to_string()))
        });
    registered.or_else(|| std::env::var("COMPUTERNAME").ok().and_then(nonempty))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn machine_id() -> Option<String> {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .and_then(nonempty)
        .or_else(|| std::env::var("HOSTNAME").ok().and_then(nonempty))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_id_hashes_to_a_stable_key() {
        let key = hashed("  abc-123 \n").unwrap();
        assert_eq!(key, hashed("abc-123").unwrap());
        assert_eq!(key.len(), 64);
        assert!(key.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(key, hashed("abc-124").unwrap());
        assert!(!key.contains("abc-123"));
    }

    #[test]
    fn an_empty_machine_id_has_no_key() {
        assert_eq!(hashed(" \n"), None);
    }
}
