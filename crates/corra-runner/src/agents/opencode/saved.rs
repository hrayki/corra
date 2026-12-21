use std::collections::{BTreeSet, HashSet, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde::de::{DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::process::{ChildStderr, Command};
use tokio::task::JoinHandle;

#[derive(Clone, Copy)]
pub(super) struct Waits {
    run: Duration,
    lock: Duration,
}

pub(super) const WAITS: Waits = Waits {
    run: Duration::from_secs(120),
    lock: Duration::from_millis(100),
};

impl Waits {
    fn within(self, left: Duration) -> Waits {
        Waits {
            run: self.run.min(left),
            ..self
        }
    }
}
const MOST: usize = 500;
const SAID: usize = 8192;
const CHILD_KEYS: [&str; 3] = ["sessionID", "sessionId", "childID"];
const MISSING: &str = "Session not found";
const LOCK_TRIES: u32 = 3;

static PARTS: AtomicU64 = AtomicU64::new(0);

fn locked(e: &anyhow::Error) -> bool {
    format!("{e:#}").contains("database is locked")
}

fn plain(id: &str) -> bool {
    corra_proto::valid_session_id(id)
}

pub(super) fn export_dir(store: &Path, session: &str) -> Option<PathBuf> {
    plain(session).then(|| store.join("corra").join(session))
}

pub(super) fn export_file(dir: &Path, session: &str) -> PathBuf {
    dir.join(format!("{session}.json"))
}

pub(super) async fn export(
    bin: &Path,
    cwd: &Path,
    session: &str,
    dir: &Path,
    waits: Waits,
) -> Result<Vec<PathBuf>> {
    tokio::fs::create_dir_all(dir).await?;
    let deadline = tokio::time::Instant::now() + waits.run * 3;
    let mut files = vec![];
    let mut seen = HashSet::from([session.to_string()]);
    let mut queue = VecDeque::from([(session.to_string(), None::<String>)]);
    while let Some((id, parent)) = queue.pop_front() {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            bail!("OpenCode took too long to export the session and its subagents");
        }
        let to = export_file(dir, &id);
        let Some(children) =
            export_one(bin, cwd, (&id, parent.as_deref()), &to, waits.within(left)).await?
        else {
            if parent.is_none() {
                return Ok(vec![]);
            }
            continue;
        };
        files.push(to);
        for child in children {
            if seen.len() < MOST && plain(&child) && seen.insert(child.clone()) {
                queue.push_back((child, Some(id.clone())));
            }
        }
    }
    Ok(files)
}

async fn export_one(
    bin: &Path,
    cwd: &Path,
    (id, parent): (&str, Option<&str>),
    to: &Path,
    waits: Waits,
) -> Result<Option<BTreeSet<String>>> {
    let part = to.with_file_name(format!(
        ".{id}.{}-{}.part",
        std::process::id(),
        PARTS.fetch_add(1, Ordering::Relaxed)
    ));
    let mut said = String::new();
    let mut missing = false;
    for form in [
        &["session", "export", "--standalone", id][..],
        &["export", id][..],
    ] {
        match export_as(bin, cwd, form, &part, waits).await {
            Ok(()) => {
                let (read, wanted, parent) =
                    (part.clone(), id.to_string(), parent.map(String::from));
                let found = tokio::task::spawn_blocking(move || {
                    read_export(&read, &wanted, parent.as_deref())
                })
                .await?;
                if let Ok(Some(_)) = &found {
                    tokio::fs::rename(&part, to).await?;
                } else {
                    drop_part(&part).await;
                }
                return found;
            }
            Err(e) => {
                said = format!("{e:#}");
                missing |= said.contains(MISSING);
            }
        }
    }
    drop_part(&part).await;
    if missing {
        return Ok(None);
    }
    bail!("OpenCode couldn't export session {id}: {said}")
}

async fn export_as(bin: &Path, cwd: &Path, args: &[&str], part: &Path, waits: Waits) -> Result<()> {
    let dir = existing(cwd);
    let mut tries = 0;
    loop {
        tries += 1;
        let out = std::fs::File::create(part)?;
        match run(bin, &dir, args, out.into(), waits.run).await {
            Ok(()) => return Ok(()),
            Err(e) if locked(&e) && tries < LOCK_TRIES => {
                tokio::time::sleep(waits.lock * tries).await;
            }
            Err(e) => return Err(e.context("exporting the session")),
        }
    }
}

async fn run<S: AsRef<std::ffi::OsStr>>(
    bin: &Path,
    dir: &Path,
    args: &[S],
    out: Stdio,
    wait: Duration,
) -> Result<()> {
    let mut child = Command::new(bin)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("starting {}", bin.display()))?;
    let group = child.id().and_then(|id| i32::try_from(id).ok());
    let said = drain(child.stderr.take());
    let finished = tokio::time::timeout(wait, child.wait()).await;
    if let Some(group) = group {
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
    let status = match finished {
        Ok(status) => status?,
        Err(_) => {
            said.abort();
            if let Err(e) = child.kill().await {
                tracing::debug!("couldn't stop OpenCode: {e}");
            }
            bail!("OpenCode took longer than {} seconds", wait.as_secs());
        }
    };
    let said = heard(said).await;
    if !status.success() {
        bail!("{status}: {}", said.trim());
    }
    Ok(())
}

fn drain(err: Option<ChildStderr>) -> JoinHandle<Vec<u8>> {
    tokio::spawn(async move {
        let mut kept = vec![];
        let Some(mut err) = err else {
            return kept;
        };
        let mut buf = [0u8; 4096];
        while let Ok(n) = err.read(&mut buf).await
            && n > 0
        {
            let room = SAID.saturating_sub(kept.len());
            kept.extend_from_slice(&buf[..n.min(room)]);
        }
        kept
    })
}

async fn heard(mut said: JoinHandle<Vec<u8>>) -> String {
    match tokio::time::timeout(Duration::from_secs(1), &mut said).await {
        Ok(Ok(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
        Ok(Err(_)) | Err(_) => {
            said.abort();
            String::new()
        }
    }
}

async fn drop_part(part: &Path) {
    if let Err(e) = tokio::fs::remove_file(part).await {
        tracing::debug!("couldn't remove {}: {e}", part.display());
    }
}

#[derive(Deserialize)]
struct Export {
    info: Info,
    messages: Children,
}

#[derive(Deserialize)]
struct Head {
    info: Info,
}

#[derive(Deserialize)]
struct Info {
    id: String,
    #[serde(default, rename = "parentID")]
    parent: Option<String>,
}

fn read_export(
    path: &Path,
    session: &str,
    parent: Option<&str>,
) -> Result<Option<BTreeSet<String>>> {
    let file = std::io::BufReader::new(std::fs::File::open(path)?);
    let e: Export = serde_json::from_reader(file)
        .with_context(|| format!("OpenCode's export of {session} isn't a session"))?;
    if e.info.id != session {
        bail!("OpenCode exported {} when asked for {session}", e.info.id);
    }
    if parent.is_some() && e.info.parent.as_deref() != parent {
        return Ok(None);
    }
    let mut children = e.messages.0;
    children.remove(session);
    Ok(Some(children))
}

struct Children(BTreeSet<String>);

impl<'de> Deserialize<'de> for Children {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut found = BTreeSet::new();
        Walk(&mut found).deserialize(d)?;
        Ok(Children(found))
    }
}

struct Walk<'a>(&'a mut BTreeSet<String>);

impl<'de> DeserializeSeed<'de> for Walk<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Walk<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let found = self.0;
        while let Some(key) = map.next_key::<String>()? {
            if CHILD_KEYS.contains(&key.as_str()) {
                if let Value::String(id) = map.next_value::<Value>()? {
                    found.insert(id);
                }
            } else {
                map.next_value_seed(Walk(&mut *found))?;
            }
        }
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let found = self.0;
        while seq.next_element_seed(Walk(&mut *found))?.is_some() {}
        Ok(())
    }

    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E>(self, _: &str) -> Result<(), E> {
        Ok(())
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }
}

pub(super) async fn import(
    bin: &Path,
    cwd: &Path,
    dir: &Path,
    session: &str,
    waits: Waits,
) -> Result<()> {
    let first = export_file(dir, session);
    if !first.is_file() {
        return Ok(());
    }
    import_one(bin, cwd, &first, waits).await?;
    let (read, own) = (dir.to_path_buf(), session.to_string());
    let mut left = tokio::task::spawn_blocking(move || saved_children(&read, &own)).await?;
    let mut done = HashSet::from([session.to_string()]);
    loop {
        let (ready, rest): (Vec<_>, Vec<_>) = left
            .into_iter()
            .partition(|(_, _, parent)| done.contains(parent));
        if ready.is_empty() {
            break;
        }
        for (file, id, _) in ready {
            match import_one(bin, cwd, &file, waits).await {
                Ok(()) => {
                    done.insert(id);
                }
                Err(e) => tracing::warn!("{e:#}"),
            }
        }
        left = rest;
    }
    Ok(())
}

fn saved_children(dir: &Path, session: &str) -> Vec<(PathBuf, String, String)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return vec![];
    };
    entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension().is_some_and(|x| x == "json")
                && !p
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        })
        .filter_map(|p| {
            let file = std::io::BufReader::new(std::fs::File::open(&p).ok()?);
            let head: Head = serde_json::from_reader(file).ok()?;
            let parent = head.info.parent?;
            (head.info.id != session && p == export_file(dir, &head.info.id)).then_some((
                p,
                head.info.id,
                parent,
            ))
        })
        .collect()
}

async fn import_one(bin: &Path, cwd: &Path, from: &Path, waits: Waits) -> Result<()> {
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
        let mut tries = 0;
        loop {
            tries += 1;
            match run(bin, &dir, form, Stdio::null(), waits.run).await {
                Ok(()) => return Ok(()),
                Err(e) if locked(&e) && tries < LOCK_TRIES => {
                    tokio::time::sleep(waits.lock * tries).await;
                }
                Err(e) => {
                    said = format!("{e:#}");
                    break;
                }
            }
        }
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
    use crate::testing::{exits, fifo, pids_written};

    const BRISK: Waits = Waits {
        lock: Duration::from_millis(1),
        ..WAITS
    };

    fn fake(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("opencode");
        std::fs::write(&bin, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    fn ids(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn a_session_is_saved_only_once_its_new_export_reads_back() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = export_dir(tmp.path(), "ses_1").unwrap();
        let v2 = fake(
            tmp.path(),
            r#"[ "$1 $2 $3" = "session export --standalone" ] || exit 2; printf '{"info":{"id":"%s"},"messages":[{},{}]}' "$4""#,
        );
        let files = export(&v2, tmp.path(), "ses_1", &dir, WAITS).await.unwrap();
        assert_eq!(files, [dir.join("ses_1.json")]);
        let v1 = fake(
            tmp.path(),
            r#"[ "$1" = "export" ] || { echo 'Unexpected positional argument' >&2; exit 1; }; echo "Exporting session: $2" >&2; printf '{"info":{"id":"%s","directory":"%s"},"messages":[{"info":{"sessionID":"%s"}},{},{}]}' "$2" "$PWD" "$2""#,
        );
        export(&v1, tmp.path(), "ses_1", &dir, WAITS).await.unwrap();
        let saved = std::fs::read_to_string(dir.join("ses_1.json")).unwrap();
        assert!(saved.contains(r#""id":"ses_1""#), "{saved}");

        for broken in [
            r#"printf '{"info":{"id":"ses_1"},"mess'"#,
            r#"printf '{"info":{"id":"ses_other"},"messages":[]}'"#,
            "echo 'Permission denied' >&2; exit 1",
        ] {
            let bin = fake(tmp.path(), broken);
            assert!(
                export(&bin, tmp.path(), "ses_1", &dir, WAITS)
                    .await
                    .is_err(),
                "{broken}"
            );
            assert_eq!(
                std::fs::read_to_string(dir.join("ses_1.json")).unwrap(),
                saved,
                "{broken}"
            );
            assert_eq!(ids(&dir), ["ses_1.json"], "{broken}");
        }

        let gone = fake(tmp.path(), r#"echo "Session not found: $4" >&2; exit 1"#);
        assert!(
            export(&gone, tmp.path(), "ses_1", &dir, WAITS)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_locked_export_or_import_retries_until_it_succeeds() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = export_dir(tmp.path(), "ses_1").unwrap();
        let export_count = tmp.path().join("export-count");
        let exporter = fake(
            tmp.path(),
            &format!(
                r#"n=$(cat {export_count:?} 2>/dev/null || echo 0); n=$((n + 1)); echo "$n" > {export_count:?}; if [ "$n" -lt 3 ]; then printf 'partial'; echo 'Error: database is locked' >&2; exit 1; fi; printf '{{"info":{{"id":"%s"}},"messages":[]}}' "$4""#,
            ),
        );
        let files = export(&exporter, tmp.path(), "ses_1", &dir, BRISK)
            .await
            .unwrap();
        assert_eq!(files, [dir.join("ses_1.json")]);
        assert_eq!(std::fs::read_to_string(&export_count).unwrap().trim(), "3");
        assert_eq!(
            std::fs::read_to_string(dir.join("ses_1.json")).unwrap(),
            r#"{"info":{"id":"ses_1"},"messages":[]}"#
        );

        let import_count = tmp.path().join("import-count");
        let importer = fake(
            tmp.path(),
            &format!(
                r#"n=$(cat {import_count:?} 2>/dev/null || echo 0); n=$((n + 1)); echo "$n" > {import_count:?}; if [ "$n" -lt 3 ]; then echo 'Failed to execute statement: database is locked' >&2; exit 1; fi"#,
            ),
        );
        import(&importer, tmp.path(), &dir, "ses_1", BRISK)
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(&import_count).unwrap().trim(), "3");
    }

    #[tokio::test]
    async fn a_locked_export_or_import_stops_after_a_bounded_number_of_retries() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = export_dir(tmp.path(), "ses_1").unwrap();
        let export_count = tmp.path().join("export-count");
        let exporter = fake(
            tmp.path(),
            &format!(
                r#"n=$(cat {export_count:?} 2>/dev/null || echo 0); n=$((n + 1)); echo "$n" > {export_count:?}; echo 'Error: database is locked' >&2; exit 1"#,
            ),
        );
        let err = export(&exporter, tmp.path(), "ses_1", &dir, BRISK)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("database is locked"), "{err:#}");
        assert_eq!(
            std::fs::read_to_string(&export_count).unwrap().trim(),
            (LOCK_TRIES * 2).to_string()
        );
        assert!(ids(&dir).is_empty());

        let import_count = tmp.path().join("import-count");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("ses_1.json"),
            r#"{"info":{"id":"ses_1"},"messages":[]}"#,
        )
        .unwrap();
        let importer = fake(
            tmp.path(),
            &format!(
                r#"n=$(cat {import_count:?} 2>/dev/null || echo 0); n=$((n + 1)); echo "$n" > {import_count:?}; echo 'Error: database is locked' >&2; exit 1"#,
            ),
        );
        let err = import(&importer, tmp.path(), &dir, "ses_1", BRISK)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("database is locked"), "{err:#}");
        assert_eq!(
            std::fs::read_to_string(&import_count).unwrap().trim(),
            (LOCK_TRIES * 2).to_string()
        );
    }

    #[tokio::test]
    async fn subagent_sessions_are_saved_with_their_parent_and_imported_after_it() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = export_dir(tmp.path(), "ses_p").unwrap();
        let bin = fake(
            tmp.path(),
            r#"case "$4" in
  ses_p) printf '{"info":{"id":"ses_p"},"messages":[{"content":[{"type":"tool","state":{"metadata":{"sessionID":"ses_c"}}}]},{"metadata":{"childID":"ses_c"}},{"text":"\"sessionID\": \"ses_fake\""},{"state":{"metadata":{"sessionID":"ses_stranger"}}}]}' ;;
  ses_c) printf '{"info":{"id":"ses_c","parentID":"ses_p"},"messages":[{"parts":[{"state":{"metadata":{"sessionId":"ses_g"}}}]}]}' ;;
  ses_g) printf '{"info":{"id":"ses_g","parentID":"ses_c"},"messages":[]}' ;;
  ses_stranger) printf '{"info":{"id":"ses_stranger","parentID":"ses_elsewhere"},"messages":[]}' ;;
  *) echo "Session not found: $4" >&2; exit 1 ;;
esac"#,
        );
        let mut files = export(&bin, tmp.path(), "ses_p", &dir, WAITS)
            .await
            .unwrap();
        files.sort();
        assert_eq!(
            files,
            [
                dir.join("ses_c.json"),
                dir.join("ses_g.json"),
                dir.join("ses_p.json")
            ]
        );
        assert_eq!(ids(&dir), ["ses_c.json", "ses_g.json", "ses_p.json"]);

        let log = tmp.path().join("imported");
        let importer = fake(
            tmp.path(),
            &format!(
                r#"f="$6"; id=$(basename "$f" .json); parent=$(sed -n 's/.*"parentID":"\([^"]*\)".*/\1/p' "$f"); if [ -n "$parent" ] && ! grep -qx "$parent" {log:?}; then echo "Not Found" >&2; exit 1; fi; echo "$id" >> {log:?}"#,
            ),
        );
        import(&importer, tmp.path(), &dir, "ses_p", WAITS)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "ses_p\nses_c\nses_g\n"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_hung_export_is_stopped_and_counts_as_failed() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = export_dir(tmp.path(), "ses_1").unwrap();
        let started = tmp.path().join("started");
        fifo(&started);
        for body in [
            format!("echo $$ > {started:?}; exec sleep 600"),
            format!("sleep 600 & echo $! > {started:?}; wait"),
        ] {
            let bin = fake(tmp.path(), &body);
            let mut pids = pids_written(&started, 2);
            let exporting = {
                let (cwd, dir) = (tmp.path().to_path_buf(), dir.clone());
                tokio::spawn(async move { export(&bin, &cwd, "ses_1", &dir, WAITS).await })
            };
            for _ in 0..2 {
                let pid = pids.recv().await.unwrap();
                tokio::time::advance(WAITS.run).await;
                assert!(exits(pid).await, "{body}: {pid} is left running");
            }
            let err = exporting.await.unwrap().unwrap_err();
            assert!(format!("{err:#}").contains("took longer"), "{err:#}");
            assert!(ids(&dir).iter().all(|n| !n.ends_with(".part")), "{body}");
        }
    }

    #[tokio::test]
    async fn an_export_that_leaves_something_running_counts_and_what_it_left_is_stopped() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = export_dir(tmp.path(), "ses_1").unwrap();
        let started = tmp.path().join("started");
        fifo(&started);
        let bin = fake(
            tmp.path(),
            &format!(
                r#"sleep 600 & echo $! > {started:?}; printf '{{"info":{{"id":"%s"}},"messages":[]}}' "$4""#
            ),
        );
        let mut pids = pids_written(&started, 1);
        let files = export(&bin, tmp.path(), "ses_1", &dir, WAITS)
            .await
            .unwrap();
        assert_eq!(files, [dir.join("ses_1.json")]);
        assert!(exits(pids.recv().await.unwrap()).await);
        assert!(ids(&dir).iter().all(|n| !n.ends_with(".part")));
    }

    #[test]
    fn only_a_plain_session_id_names_a_folder() {
        let store = Path::new("/home/me/.local/share/opencode");
        assert_eq!(
            export_dir(store, "ses_d9ac0610cffez3TJYZk3FiyEbd").unwrap(),
            store.join("corra/ses_d9ac0610cffez3TJYZk3FiyEbd")
        );
        assert_eq!(export_dir(store, "../../etc/passwd"), None);
        assert_eq!(export_dir(store, ""), None);
    }
}
