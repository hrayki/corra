use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde::de::IgnoredAny;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

const WAIT: Duration = Duration::from_secs(120);

pub(super) fn export_path(store: &Path, session: &str) -> Option<PathBuf> {
    let plain = !session.is_empty()
        && session
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    plain.then(|| store.join("corra").join(format!("{session}.json")))
}

pub(super) async fn export(bin: &Path, cwd: &Path, session: &str, to: &Path) -> Result<()> {
    if let Some(dir) = to.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let part = to.with_extension("json.part");
    let mut said = String::new();
    for form in [
        &["session", "export", "--standalone", session][..],
        &["export", session][..],
    ] {
        match export_as(bin, cwd, form, &part).await {
            Ok(()) => {
                let (checked, wanted) = (part.clone(), session.to_string());
                let read = tokio::task::spawn_blocking(move || check(&checked, &wanted)).await?;
                if let Err(e) = read {
                    drop_part(&part).await;
                    return Err(e);
                }
                tokio::fs::rename(&part, to).await?;
                return Ok(());
            }
            Err(e) => said = format!("{e:#}"),
        }
    }
    drop_part(&part).await;
    bail!("OpenCode couldn't export session {session}: {said}")
}

async fn export_as(bin: &Path, cwd: &Path, args: &[&str], part: &Path) -> Result<()> {
    let out = std::fs::File::create(part)?;
    let mut child = Command::new(bin)
        .args(args)
        .current_dir(existing(cwd))
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("starting {}", bin.display()))?;
    let mut said = vec![];
    if let Some(err) = child.stderr.take()
        && let Err(e) = err.take(8192).read_to_end(&mut said).await
    {
        tracing::debug!("couldn't read what OpenCode said: {e}");
    }
    let status = tokio::time::timeout(WAIT, child.wait())
        .await
        .context("OpenCode took too long to export the session")??;
    if !status.success() {
        bail!("{status}: {}", String::from_utf8_lossy(&said).trim());
    }
    Ok(())
}

async fn drop_part(part: &Path) {
    if let Err(e) = tokio::fs::remove_file(part).await {
        tracing::debug!("couldn't remove {}: {e}", part.display());
    }
}

#[derive(Deserialize)]
struct Export {
    info: Info,
    messages: Vec<IgnoredAny>,
}

#[derive(Deserialize)]
struct Info {
    id: String,
}

fn check(path: &Path, session: &str) -> Result<usize> {
    let file = std::io::BufReader::new(std::fs::File::open(path)?);
    let e: Export = serde_json::from_reader(file)
        .with_context(|| format!("OpenCode's export of {session} isn't a session"))?;
    if e.info.id != session {
        bail!("OpenCode exported {} when asked for {session}", e.info.id);
    }
    Ok(e.messages.len())
}

pub(super) async fn import(bin: &Path, cwd: &Path, from: &Path) -> Result<()> {
    let dir = existing(cwd);
    let mut said = String::new();
    let v2 = [
        "session".as_ref(),
        "import".as_ref(),
        "--standalone".as_ref(),
        "--directory".as_ref(),
        dir.as_os_str(),
        from.as_os_str(),
    ];
    let v1 = ["import".as_ref(), from.as_os_str()];
    for form in [&v2[..], &v1[..]] {
        let out = tokio::time::timeout(
            WAIT,
            Command::new(bin)
                .args(form)
                .current_dir(&dir)
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output(),
        )
        .await
        .context("OpenCode took too long to import the session")??;
        if out.status.success() {
            return Ok(());
        }
        said = format!(
            "{}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    bail!("OpenCode couldn't import {} ({said})", from.display())
}

fn existing(cwd: &Path) -> PathBuf {
    if cwd.is_dir() {
        cwd.to_path_buf()
    } else {
        crate::paths::home()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("opencode");
        std::fs::write(&bin, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    #[tokio::test]
    async fn a_session_is_saved_only_once_its_new_export_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let to = export_path(dir.path(), "ses_1").unwrap();
        let v2 = fake(
            dir.path(),
            r#"[ "$1 $2 $3" = "session export --standalone" ] || exit 2; printf '{"info":{"id":"%s"},"messages":[{},{}]}' "$4""#,
        );
        export(&v2, dir.path(), "ses_1", &to).await.unwrap();
        assert_eq!(check(&to, "ses_1").unwrap(), 2);
        let v1 = fake(
            dir.path(),
            r#"[ "$1" = "export" ] || { echo 'Unexpected positional argument' >&2; exit 1; }; echo "Exporting session: $2" >&2; printf '{"info":{"id":"%s","directory":"%s"},"messages":[{},{},{}]}' "$2" "$PWD""#,
        );
        export(&v1, dir.path(), "ses_1", &to).await.unwrap();
        let saved = std::fs::read_to_string(&to).unwrap();
        assert!(saved.contains(r#""id":"ses_1""#), "{saved}");
        assert_eq!(check(&to, "ses_1").unwrap(), 3);

        for broken in [
            r#"printf '{"info":{"id":"ses_1"},"mess'"#,
            r#"printf '{"info":{"id":"ses_other"},"messages":[]}'"#,
            "echo 'Session not found' >&2; exit 1",
        ] {
            let bin = fake(dir.path(), broken);
            assert!(
                export(&bin, dir.path(), "ses_1", &to).await.is_err(),
                "{broken}"
            );
            assert_eq!(std::fs::read_to_string(&to).unwrap(), saved, "{broken}");
            assert!(!to.with_extension("json.part").exists());
        }
    }

    #[test]
    fn only_a_plain_session_id_names_a_file() {
        let store = Path::new("/home/me/.local/share/opencode");
        assert_eq!(
            export_path(store, "ses_d9ac0610cffez3TJYZk3FiyEbd").unwrap(),
            store.join("corra/ses_d9ac0610cffez3TJYZk3FiyEbd.json")
        );
        assert_eq!(export_path(store, "../../etc/passwd"), None);
        assert_eq!(export_path(store, ""), None);
    }
}
