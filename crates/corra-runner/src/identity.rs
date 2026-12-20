use std::path::Path;

use sha2::{Digest, Sha256};

pub fn computer_id() -> Option<String> {
    computer_id_from(raw_machine_id())
}

pub fn persisted_computer_id(token_path: &Path) -> Option<String> {
    token_path.file_name()?;
    let path = token_path.with_file_name("computer-id");
    if let Some(value) = read_persisted(&path) {
        return Some(value);
    }
    let value = hex(&Sha256::digest(
        format!(
            "corra-computer-persisted-v1:{}:{}",
            uuid::Uuid::now_v7().simple(),
            uuid::Uuid::now_v7().simple()
        )
        .as_bytes(),
    ));
    write_persisted(&path, &value)
}

fn read_persisted(path: &Path) -> Option<String> {
    let value = normalize(&std::fs::read_to_string(path).ok()?)?;
    (value.len() == 64
        && value.bytes().all(|b| b.is_ascii_hexdigit())
        && value.bytes().any(|b| b != b'0'))
    .then_some(value)
}

fn write_persisted(path: &Path, value: &str) -> Option<String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok()?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(mut file) => {
            use std::io::Write;
            file.write_all(value.as_bytes()).ok()?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if let Some(existing) = read_persisted(path) {
                return Some(existing);
            }
            let mut options = std::fs::OpenOptions::new();
            options.write(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(path).ok()?;
            use std::io::Write;
            file.write_all(value.as_bytes()).ok()?;
        }
        Err(_) => return None,
    }
    crate::paths::private_file(path).ok()?;
    Some(value.to_string())
}

pub fn previous_token_hash(token_path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(token_path).ok()?;
    let token = raw.trim();
    (!token.is_empty()).then(|| token_hash(token))
}

pub fn token_hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn computer_id_from(raw: Option<String>) -> Option<String> {
    let normalized = normalize(&raw?)?;
    Some(hex(&Sha256::digest(
        format!("corra-computer-v1:{normalized}").as_bytes(),
    )))
}

fn normalize(raw: &str) -> Option<String> {
    let value = raw
        .trim()
        .trim_matches('"')
        .trim()
        .trim_matches(['{', '}'])
        .trim()
        .to_ascii_lowercase();
    if value.len() < 8
        || !value.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        || value.chars().all(|c| c == '0' || c == '-')
    {
        return None;
    }
    Some(value)
}

fn raw_machine_id() -> Option<String> {
    #[cfg(target_os = "linux")]
    return linux_machine_id();
    #[cfg(target_os = "macos")]
    return macos_machine_id();
    #[cfg(target_os = "windows")]
    return windows_machine_id();
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    None
}

#[cfg(target_os = "linux")]
fn linux_machine_id() -> Option<String> {
    for path in ["/etc/machine-id", "/var/lib/dbus/machine-id"] {
        if let Ok(raw) = std::fs::read_to_string(path)
            && normalize(&raw).is_some()
        {
            return Some(raw);
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn macos_machine_id() -> Option<String> {
    let out = std::process::Command::new("/usr/sbin/ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_ioreg(&String::from_utf8_lossy(&out.stdout))
}

pub fn parse_ioreg(text: &str) -> Option<String> {
    let at = text.find("IOPlatformUUID")?;
    let rest = &text[at..];
    let eq = rest.find('=')?;
    let value = &rest[eq + 1..];
    let open = value.find('"')?;
    let close = value[open + 1..].find('"')?;
    Some(value[open + 1..open + 1 + close].to_string())
}

#[cfg(target_os = "windows")]
fn windows_machine_id() -> Option<String> {
    let out = std::process::Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Cryptography",
            "/v",
            "MachineGuid",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_reg_query(&String::from_utf8_lossy(&out.stdout))
}

pub fn parse_reg_query(text: &str) -> Option<String> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() == Some("MachineGuid") {
            return parts.last().map(str::to_string);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_machine_id_hashes_the_same_whatever_case_or_wrapping_it_arrives_in() {
        let want =
            computer_id_from(Some("ABCDEF12-3456-7890-ABCD-EF1234567890".to_string())).unwrap();
        assert_eq!(want.len(), 64);
        assert!(want.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(
            computer_id_from(Some("{abcdef12-3456-7890-abcd-ef1234567890}".to_string())),
            Some(want.clone())
        );
        assert_eq!(
            computer_id_from(Some(
                "  \"ABCDEF12-3456-7890-ABCD-EF1234567890\"\n".to_string()
            )),
            Some(want)
        );
    }

    #[test]
    fn a_token_hashes_to_its_sha256_hex() {
        assert_eq!(
            token_hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn a_persisted_computer_id_is_made_once_and_kept_beside_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let token = dir.path().join("token");
        let made = persisted_computer_id(&token).unwrap();
        assert_eq!(made.len(), 64);
        assert!(made.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(persisted_computer_id(&token).unwrap(), made);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("computer-id")).unwrap(),
            made
        );
        std::fs::write(dir.path().join("computer-id"), "junk\n").unwrap();
        let remade = persisted_computer_id(&token).unwrap();
        assert_eq!(remade.len(), 64);
        assert_eq!(persisted_computer_id(&token).unwrap(), remade);
        std::fs::write(
            dir.path().join("computer-id"),
            format!("{}\n", "AB".repeat(32)),
        )
        .unwrap();
        assert_eq!(persisted_computer_id(&token).unwrap(), "ab".repeat(32));
        for junk in ["zz".repeat(32), "0".repeat(64)] {
            std::fs::write(dir.path().join("computer-id"), format!("{junk}\n")).unwrap();
            let remade = persisted_computer_id(&token).unwrap();
            assert_eq!(remade.len(), 64);
            assert!(remade.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(remade.bytes().any(|b| b != b'0'));
            assert_eq!(persisted_computer_id(&token).unwrap(), remade);
        }
    }

    #[test]
    fn a_previous_token_hash_reads_the_token_file_itself() {
        let dir = tempfile::tempdir().unwrap();
        let token = dir.path().join("token");
        assert_eq!(previous_token_hash(&token), None);
        std::fs::write(&token, "  \n").unwrap();
        assert_eq!(previous_token_hash(&token), None);
        std::fs::write(&token, "abc\n").unwrap();
        assert_eq!(previous_token_hash(&token), Some(token_hash("abc")));
    }

    #[test]
    fn a_persisted_computer_id_gives_up_without_a_token_name_or_parent() {
        assert_eq!(persisted_computer_id(Path::new("/")), None);
        let dir = tempfile::tempdir().unwrap();
        let not_a_dir = dir.path().join("file");
        std::fs::write(&not_a_dir, "mine").unwrap();
        assert_eq!(persisted_computer_id(&not_a_dir.join("token")), None);
    }

    #[test]
    fn missing_or_zero_machine_ids_have_no_computer_id() {
        assert_eq!(computer_id_from(None), None);
        assert_eq!(
            computer_id_from(Some("00000000000000000000000000000000".to_string())),
            None
        );
        assert_eq!(computer_id_from(Some("  \n".to_string())), None);
        assert_eq!(computer_id_from(Some("short".to_string())), None);
    }

    #[test]
    fn ioreg_and_reg_output_give_up_their_machine_ids() {
        assert_eq!(
            parse_ioreg("{\n    \"IOPlatformUUID\" = \"ABCDEF12-3456-7890-ABCD-EF1234567890\"\n}")
                .as_deref(),
            Some("ABCDEF12-3456-7890-ABCD-EF1234567890")
        );
        assert_eq!(parse_ioreg("nothing here"), None);
        assert_eq!(
            parse_reg_query(
                "HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Cryptography\r\n    MachineGuid    REG_SZ    {ABCDEF12-3456-7890-ABCD-EF1234567890}\r\n"
            )
            .as_deref(),
            Some("{ABCDEF12-3456-7890-ABCD-EF1234567890}")
        );
        assert_eq!(parse_reg_query("nothing here"), None);
    }
}
