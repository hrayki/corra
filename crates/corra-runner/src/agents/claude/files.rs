pub fn config_dir() -> std::path::PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| crate::paths::home().join(".claude"))
}

pub(super) fn java_hash(s: &str) -> i32 {
    let mut h: i32 = 0;
    for u in s.encode_utf16() {
        h = h.wrapping_shl(5).wrapping_sub(h).wrapping_add(u as i32);
    }
    h
}

pub(super) fn to_base36(mut n: u64) -> String {
    const D: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".into();
    }
    let mut out = vec![];
    while n > 0 {
        out.push(D[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap()
}

pub fn project_slug(cwd: &str) -> String {
    let n: String = cwd
        .encode_utf16()
        .map(|u| {
            if u < 128 && (u as u8).is_ascii_alphanumeric() {
                u as u8 as char
            } else {
                '-'
            }
        })
        .collect();
    if n.len() <= 200 {
        n
    } else {
        format!(
            "{}-{}",
            &n[..200],
            to_base36(java_hash(cwd).unsigned_abs() as u64)
        )
    }
}

pub fn session_base(cwd: &std::path::Path) -> std::path::PathBuf {
    config_dir()
        .join("projects")
        .join(project_slug(&cwd.to_string_lossy()))
}

pub fn session_files(cwd: &std::path::Path, session_id: &str) -> Vec<std::path::PathBuf> {
    session_files_in(&session_base(cwd), session_id)
}

pub(super) fn session_files_in(
    base: &std::path::Path,
    session_id: &str,
) -> Vec<std::path::PathBuf> {
    if !corra_proto::valid_session_id(session_id) {
        return vec![];
    }
    let mut out = vec![];
    let main = base.join(format!("{session_id}.jsonl"));
    if main.exists() {
        out.push(main);
    }
    crate::sync::walk(&base.join(session_id), &mut out);
    out
}
