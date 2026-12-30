use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use corra_sign::release::copy_hashed;
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use serde::de::{DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::process::{ChildStderr, Command};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

use super::NO_WATCHERS;
use super::database::{self, Seen};
use crate::agents::updates::stamp;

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

const PROCESS_BYTES: u64 = 160 << 20;

static RUNNING: LazyLock<Semaphore> =
    LazyLock::new(|| Semaphore::new(crate::HOST.jobs(PROCESS_BYTES)));

static FORMS: LazyLock<Mutex<HashMap<(String, &'static str), usize>>> =
    LazyLock::new(Default::default);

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

pub(super) struct Cli {
    pub bin: PathBuf,
    pub cwd: PathBuf,
    pub databases: Option<PathBuf>,
    pub waits: Waits,
}

#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    file: String,
    state: Option<String>,
}

type AllKept = HashMap<String, Kept>;

fn kept_file(dir: &Path) -> PathBuf {
    dir.with_extension("kept")
}

fn read_kept(dir: &Path) -> AllKept {
    std::fs::read(kept_file(dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_kept(dir: &Path, kept: &AllKept) {
    let to = kept_file(dir);
    let part = dir.with_extension(format!(
        "{}-{}.part",
        std::process::id(),
        PARTS.fetch_add(1, Ordering::Relaxed)
    ));
    let written = serde_json::to_vec(kept)
        .map_err(std::io::Error::from)
        .and_then(|b| std::fs::write(&part, b))
        .and_then(|()| std::fs::rename(&part, &to));
    if let Err(e) = written {
        tracing::debug!("couldn't note what {} holds: {e}", dir.display());
    }
}

fn sha256_of(file: &Path) -> std::io::Result<String> {
    copy_hashed(&mut std::fs::File::open(file)?, &mut std::io::sink())
}

struct Exported {
    file: PathBuf,
    id: String,
    children: BTreeSet<String>,
    kept: Kept,
}

impl Cli {
    fn program(&self) -> String {
        format!("{} {:?}", self.bin.display(), stamp(&self.bin))
    }

    async fn look(&self, id: &str) -> Result<Option<Seen>> {
        let folder = self
            .databases
            .clone()
            .context("OpenCode's database isn't known")?;
        let (id, program) = (id.to_string(), self.program());
        let seen = tokio::task::spawn_blocking(move || database::look(&folder, &id)).await??;
        Ok(seen.map(|s| Seen {
            state: format!("{} {program}", s.state),
            ..s
        }))
    }

    pub(super) async fn export(&self, session: &str, dir: &Path) -> Result<Vec<PathBuf>> {
        tokio::fs::create_dir_all(dir).await?;
        let deadline = tokio::time::Instant::now() + self.waits.run * 3;
        let mut kept = read_kept(dir);
        let known = kept.clone();
        let listed = matches!(self.look(session).await, Ok(Some(_)));
        let one = |id: String, parent: Option<String>| {
            let before = known.get(&id).cloned().filter(|_| listed);
            async move {
                self.export_one(dir, id, parent, listed, before, deadline)
                    .await
            }
        };
        let mut seen = HashSet::from([session.to_string()]);
        let mut going = FuturesUnordered::from_iter([one(session.to_string(), None)]);
        let mut files = vec![];
        let mut failed = None;
        while let Some(done) = going.next().await {
            let exported = match done {
                Ok(Some(exported)) => exported,
                Ok(None) => continue,
                Err(e) => {
                    failed.get_or_insert(e);
                    continue;
                }
            };
            kept.insert(exported.id.clone(), exported.kept);
            write_kept(dir, &kept);
            files.push(exported.file);
            for child in exported.children {
                if failed.is_none()
                    && seen.len() < MOST
                    && plain(&child)
                    && seen.insert(child.clone())
                {
                    going.push(one(child, Some(exported.id.clone())));
                }
            }
        }
        match failed {
            Some(e) => Err(e),
            None => Ok(files),
        }
    }

    async fn export_one(
        &self,
        dir: &Path,
        id: String,
        parent: Option<String>,
        listed: bool,
        before: Option<Kept>,
        deadline: tokio::time::Instant,
    ) -> Result<Option<Exported>> {
        let file = export_file(dir, &id);
        let now = if listed {
            self.look(&id).await.ok()
        } else {
            None
        };
        let here = now.as_ref().map(|now| now.as_ref().map(|n| &n.parent));
        if parent.is_some() && here.is_some_and(|here| here != Some(&parent)) {
            return Ok(None);
        }
        let state = now.flatten().map(|n| n.state);
        if parent.is_some()
            && let Some(kept) = before.filter(|k| k.state.is_some() && k.state == state)
            && let Some(children) = as_kept(&file, &kept, &id, &parent).await?
        {
            return Ok(Some(Exported {
                file,
                id,
                children,
                kept,
            }));
        }
        let _turn = RUNNING.acquire().await?;
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            bail!("OpenCode took too long to export the session and its subagents");
        }
        let waits = self.waits.within(left);
        let Some(children) = self
            .export_now((&id, parent.as_deref()), &file, waits)
            .await?
        else {
            return Ok(None);
        };
        let hashed = file.clone();
        let kept = Kept {
            file: tokio::task::spawn_blocking(move || sha256_of(&hashed)).await??,
            state,
        };
        Ok(Some(Exported {
            file,
            id,
            children,
            kept,
        }))
    }

    async fn export_now(
        &self,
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
        for (n, form) in [
            &["session", "export", "--standalone", id][..],
            &["export", id][..],
        ]
        .into_iter()
        .enumerate()
        {
            if self.speaks("export").is_some_and(|form| form != n) {
                continue;
            }
            match self.export_as(form, &part, waits).await {
                Ok(()) => {
                    self.spoke("export", n);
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

    fn speaks(&self, what: &'static str) -> Option<usize> {
        let forms = FORMS.lock().unwrap();
        forms.get(&(self.program(), what)).copied()
    }

    fn spoke(&self, what: &'static str, form: usize) {
        FORMS.lock().unwrap().insert((self.program(), what), form);
    }

    async fn export_as(&self, args: &[&str], part: &Path, waits: Waits) -> Result<()> {
        let dir = existing(&self.cwd);
        let mut tries = 0;
        loop {
            tries += 1;
            let out = std::fs::File::create(part)?;
            match run(&self.bin, &dir, args, out.into(), waits.run).await {
                Ok(()) => return Ok(()),
                Err(e) if locked(&e) && tries < LOCK_TRIES => {
                    tokio::time::sleep(waits.lock * tries).await;
                }
                Err(e) => return Err(e.context("exporting the session")),
            }
        }
    }
}

async fn as_kept(
    file: &Path,
    kept: &Kept,
    id: &str,
    parent: &Option<String>,
) -> Result<Option<BTreeSet<String>>> {
    let (file, sha256) = (file.to_path_buf(), kept.file.clone());
    let (id, parent) = (id.to_string(), parent.clone());
    let children = tokio::task::spawn_blocking(move || {
        if sha256_of(&file).ok()? != sha256 {
            return None;
        }
        read_export(&file, &id, parent.as_deref()).ok()?
    });
    Ok(children.await?)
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
        .env_remove("CORRA_TOKEN")
        .env_remove("CORRA_TOKEN_FILE")
        .env("OPENCODE_DISABLE_AUTOUPDATE", "1")
        .env(NO_WATCHERS, "1")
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

impl Cli {
    pub(super) async fn import(&self, session: &str, dir: &Path) -> Result<()> {
        let first = export_file(dir, session);
        if !first.is_file() {
            return Ok(());
        }
        let mut kept = read_kept(dir);
        let root = self.import_one(session, &first, kept.get(session)).await?;
        kept.insert(session.to_string(), root);
        write_kept(dir, &kept);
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
            let mut going: FuturesUnordered<_> = ready
                .into_iter()
                .map(|(file, id, _)| {
                    let before = kept.get(&id).cloned();
                    async move {
                        let now = self.import_one(&id, &file, before.as_ref()).await;
                        (id, now)
                    }
                })
                .collect();
            while let Some((id, now)) = going.next().await {
                match now {
                    Ok(now) => {
                        kept.insert(id.clone(), now);
                        write_kept(dir, &kept);
                        done.insert(id);
                    }
                    Err(e) => tracing::warn!("{e:#}"),
                }
            }
            left = rest;
        }
        Ok(())
    }

    async fn import_one(&self, id: &str, from: &Path, before: Option<&Kept>) -> Result<Kept> {
        let file = {
            let from = from.to_path_buf();
            tokio::task::spawn_blocking(move || sha256_of(&from)).await??
        };
        let here = self.look(id).await;
        if let (Some(before), Ok(Some(_))) = (before.filter(|k| k.file == file), &here) {
            return Ok(before.clone());
        }
        self.import_now(from).await?;
        let state = match here {
            Ok(None) => self.look(id).await.ok().flatten().map(|s| s.state),
            Ok(Some(_)) | Err(_) => None,
        };
        Ok(Kept { file, state })
    }

    async fn import_now(&self, from: &Path) -> Result<()> {
        let _turn = RUNNING.acquire().await?;
        let dir = existing(&self.cwd);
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
        for (n, form) in [&v2[..], &v1[..]].into_iter().enumerate() {
            if self.speaks("import").is_some_and(|form| form != n) {
                continue;
            }
            let mut tries = 0;
            loop {
                tries += 1;
                match run(&self.bin, &dir, form, Stdio::null(), self.waits.run).await {
                    Ok(()) => {
                        self.spoke("import", n);
                        return Ok(());
                    }
                    Err(e) if locked(&e) && tries < LOCK_TRIES => {
                        tokio::time::sleep(self.waits.lock * tries).await;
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

    fn cli(bin: &Path, cwd: &Path, waits: Waits) -> Cli {
        Cli {
            bin: bin.to_path_buf(),
            cwd: cwd.to_path_buf(),
            databases: None,
            waits,
        }
    }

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
        let files = cli(&v2, tmp.path(), WAITS)
            .export("ses_1", &dir)
            .await
            .unwrap();
        assert_eq!(files, [dir.join("ses_1.json")]);
        let v1 = fake(
            tmp.path(),
            r#"[ "$1" = "export" ] || { echo 'Unexpected positional argument' >&2; exit 1; }; echo "Exporting session: $2" >&2; printf '{"info":{"id":"%s","directory":"%s"},"messages":[{"info":{"sessionID":"%s"}},{},{}]}' "$2" "$PWD" "$2""#,
        );
        cli(&v1, tmp.path(), WAITS)
            .export("ses_1", &dir)
            .await
            .unwrap();
        let saved = std::fs::read_to_string(dir.join("ses_1.json")).unwrap();
        assert!(saved.contains(r#""id":"ses_1""#), "{saved}");

        for broken in [
            r#"printf '{"info":{"id":"ses_1"},"mess'"#,
            r#"printf '{"info":{"id":"ses_other"},"messages":[]}'"#,
            "echo 'Permission denied' >&2; exit 1",
        ] {
            let bin = fake(tmp.path(), broken);
            assert!(
                cli(&bin, tmp.path(), WAITS)
                    .export("ses_1", &dir)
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
            cli(&gone, tmp.path(), WAITS)
                .export("ses_1", &dir)
                .await
                .unwrap()
                .is_empty()
        );
    }

    fn database(folder: &Path) -> rusqlite::Connection {
        let db = rusqlite::Connection::open(folder.join("opencode.db")).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, time_updated INTEGER);
             CREATE TABLE part (id TEXT PRIMARY KEY, session_id TEXT, time_updated INTEGER, data TEXT);
             INSERT INTO session VALUES ('ses_p', NULL, 1), ('ses_a', 'ses_p', 1), ('ses_b', 'ses_p', 1), ('ses_x', NULL, 1);
             INSERT INTO part VALUES ('1', 'ses_a', 5, 'one'), ('2', 'ses_b', 5, 'one');",
        )
        .unwrap();
        db
    }

    const FAMILY: &str = r#"case "$2" in
  ses_p) printf '{"info":{"id":"ses_p"},"messages":[{"sessionID":"ses_a"},{"sessionID":"ses_b"},{"sessionID":"ses_x"}]}' ;;
  *) printf '{"info":{"id":"%s","parentID":"ses_p"},"messages":[]}' "$2" ;;
esac"#;

    fn told(log: &Path) -> Vec<String> {
        let said = std::fs::read_to_string(log).unwrap_or_default();
        let mut said: Vec<String> = said.lines().map(String::from).collect();
        said.sort();
        std::fs::write(log, "").unwrap();
        said
    }

    #[tokio::test]
    async fn only_subagents_that_changed_since_their_last_save_are_exported_again() {
        let tmp = tempfile::tempdir().unwrap();
        let db = database(tmp.path());
        let dir = export_dir(tmp.path(), "ses_p").unwrap();
        let log = tmp.path().join("log");
        let bin = fake(
            tmp.path(),
            &format!(r#"echo "$*" >> {log:?}; [ "$1" = export ] || exit 1; {FAMILY}"#),
        );
        let cli = Cli {
            databases: Some(tmp.path().to_path_buf()),
            ..cli(&bin, tmp.path(), WAITS)
        };
        let all = ["ses_a.json", "ses_b.json", "ses_p.json"].map(|f| dir.join(f));
        let save = async || {
            let mut files = cli.export("ses_p", &dir).await.unwrap();
            files.sort();
            assert_eq!(files, all);
            told(&log)
        };
        assert_eq!(
            save().await,
            [
                "export ses_a",
                "export ses_b",
                "export ses_p",
                "session export --standalone ses_p"
            ]
        );
        assert_eq!(save().await, ["export ses_p"]);

        db.execute("UPDATE part SET data = 'longer' WHERE id = '1'", [])
            .unwrap();
        assert_eq!(save().await, ["export ses_a", "export ses_p"]);
        db.execute("UPDATE part SET time_updated = 6 WHERE id = '2'", [])
            .unwrap();
        assert_eq!(save().await, ["export ses_b", "export ses_p"]);

        std::fs::write(dir.join("ses_a.json"), "not what was exported").unwrap();
        assert_eq!(save().await, ["export ses_a", "export ses_p"]);

        db.execute_batch("DROP TABLE session").unwrap();
        cli.export("ses_p", &dir).await.unwrap();
        assert_eq!(
            told(&log),
            [
                "export ses_a",
                "export ses_b",
                "export ses_p",
                "export ses_x"
            ],
            "a database it can't read saves everything"
        );
    }

    #[tokio::test]
    async fn a_save_that_failed_goes_on_from_the_subagents_it_had() {
        let tmp = tempfile::tempdir().unwrap();
        let _db = database(tmp.path());
        let dir = export_dir(tmp.path(), "ses_p").unwrap();
        let log = tmp.path().join("log");
        let broken = tmp.path().join("broken");
        std::fs::write(&broken, "").unwrap();
        let bin = fake(
            tmp.path(),
            &format!(
                r#"[ "$1" = export ] || exit 1; echo "$2" >> {log:?}; if [ "$2" = ses_b ] && [ -e {broken:?} ]; then exit 1; fi; {FAMILY}"#
            ),
        );
        let cli = Cli {
            databases: Some(tmp.path().to_path_buf()),
            ..cli(&bin, tmp.path(), WAITS)
        };
        assert!(cli.export("ses_p", &dir).await.is_err());
        assert_eq!(told(&log), ["ses_a", "ses_b", "ses_p"]);
        std::fs::remove_file(&broken).unwrap();
        assert_eq!(cli.export("ses_p", &dir).await.unwrap().len(), 3);
        assert_eq!(told(&log), ["ses_b", "ses_p"]);
    }

    #[tokio::test]
    async fn a_session_is_imported_unless_this_machine_has_what_the_file_holds() {
        let tmp = tempfile::tempdir().unwrap();
        let db = database(tmp.path());
        let dir = export_dir(tmp.path(), "ses_p").unwrap();
        let log = tmp.path().join("log");
        let bin = fake(
            tmp.path(),
            &format!(
                r#"case "$1" in import) basename "$2" .json >> {log:?} ;; export) echo "$1 $2" >> {log:?}; {FAMILY} ;; *) exit 1 ;; esac"#
            ),
        );
        let cli = Cli {
            databases: Some(tmp.path().to_path_buf()),
            ..cli(&bin, tmp.path(), WAITS)
        };
        cli.export("ses_p", &dir).await.unwrap();
        told(&log);
        cli.import("ses_p", &dir).await.unwrap();
        assert_eq!(told(&log), Vec::<String>::new());

        db.execute("DELETE FROM session WHERE id = 'ses_a'", [])
            .unwrap();
        cli.import("ses_p", &dir).await.unwrap();
        assert_eq!(told(&log), ["ses_a"]);
        db.execute("INSERT INTO session VALUES ('ses_a', 'ses_p', 1)", [])
            .unwrap();

        std::fs::write(
            dir.join("ses_b.json"),
            r#"{"info":{"id":"ses_b","parentID":"ses_p"},"messages":[{"older":true}]}"#,
        )
        .unwrap();
        cli.import("ses_p", &dir).await.unwrap();
        assert_eq!(told(&log), ["ses_b"]);
        cli.export("ses_p", &dir).await.unwrap();
        assert!(
            told(&log).contains(&"export ses_b".to_string()),
            "what only this machine has was left out of the save"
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
        let files = cli(&exporter, tmp.path(), BRISK)
            .export("ses_1", &dir)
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
        cli(&importer, tmp.path(), BRISK)
            .import("ses_1", &dir)
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(&import_count).unwrap().trim(), "3");
    }

    #[tokio::test]
    async fn a_store_that_stays_locked_fails_the_export_and_the_import() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = export_dir(tmp.path(), "ses_1").unwrap();
        let locked = fake(tmp.path(), "echo 'Error: database is locked' >&2; exit 1");
        let exported = cli(&locked, tmp.path(), BRISK).export("ses_1", &dir).await;
        assert!(exported.is_err());
        assert!(ids(&dir).is_empty());

        std::fs::write(
            dir.join("ses_1.json"),
            r#"{"info":{"id":"ses_1"},"messages":[]}"#,
        )
        .unwrap();
        let imported = cli(&locked, tmp.path(), BRISK).import("ses_1", &dir).await;
        assert!(imported.is_err());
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
        let mut files = cli(&bin, tmp.path(), WAITS)
            .export("ses_p", &dir)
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
        cli(&importer, tmp.path(), WAITS)
            .import("ses_p", &dir)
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
                tokio::spawn(async move { cli(&bin, &cwd, WAITS).export("ses_1", &dir).await })
            };
            for _ in 0..2 {
                let pid = pids.recv().await.unwrap();
                tokio::time::advance(WAITS.run).await;
                assert!(exits(pid).await, "{body}: {pid} is left running");
            }
            assert!(exporting.await.unwrap().is_err(), "{body}");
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
        let files = cli(&bin, tmp.path(), WAITS)
            .export("ses_1", &dir)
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
