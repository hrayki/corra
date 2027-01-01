use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use corra_proto::now_ms;
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};
use serde::{Deserialize, Serialize};

pub const CHILD: &str = "CORRA_STORAGE_CHILD";
const HOLDER: &str = "CORRA_STORAGE_HOLDER";
const LAST_HOLDER: &str = "lease-holder";
const SOCKET: &str = "/tmp/corra-litestream.sock";
const WAL_TRUNCATE_PAGES: u32 = 4096;

static RELEASED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct Storage {
    endpoint: String,
    bucket_name: String,
    prefix: String,
    region: String,
    bucket: Bucket,
    creds: Credentials,
    http: reqwest::Client,
    ends: AccessEnds,
}

pub struct BlobUpload {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Debug)]
pub struct Answered {
    pub status: reqwest::StatusCode,
    pub timed_out: bool,
}

impl std::fmt::Display for Answered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.timed_out {
            return write!(f, "the storage bucket stopped waiting for a blob's bytes");
        }
        write!(f, "the storage bucket answered {} for a blob", self.status)
    }
}

impl std::error::Error for Answered {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrote {
    Created,
    Existed,
}

pub struct Listed {
    pub sha256: String,
    pub modified_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lease {
    pub holder: String,
    pub at: i64,
    pub released: bool,
    #[serde(default)]
    pub access_ends: i64,
}

#[derive(Clone, Debug)]
pub enum Cond {
    Absent,
    Match(String),
}

#[derive(Debug, PartialEq)]
pub enum Put {
    Done,
    Conflict,
}

#[derive(Clone, Debug)]
pub struct Held {
    pub lease: Lease,
    pub tag: String,
    pub age_ms: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Taken {
    pub access_ends: i64,
    pub from: Option<String>,
}

#[async_trait::async_trait]
pub trait LeaseStore: Send + Sync {
    async fn get(&self) -> Result<Option<Held>>;
    async fn put(&self, lease: &Lease, cond: Cond) -> Result<Put>;
    fn ends(&self) -> &AccessEnds;
}

#[derive(Clone, Copy)]
pub struct Timing {
    pub renew: Duration,
    pub retry: Duration,
    pub give_up: Duration,
    pub stale_ms: i64,
    pub poll: Duration,
}

pub const TIMING: Timing = Timing {
    renew: Duration::from_secs(5),
    retry: Duration::from_secs(1),
    give_up: Duration::from_secs(60),
    stale_ms: 90_000,
    poll: Duration::from_secs(2),
};

#[derive(Debug, PartialEq)]
pub enum Lost {
    TakenBy(String),
    Unreachable,
}

const SEEN_ENDS: &str = "CORRA_LEASE_ACCESS_ENDS";

#[derive(Default)]
pub struct AccessEnds {
    count: std::sync::atomic::AtomicI64,
    grew: tokio::sync::Notify,
}

impl AccessEnds {
    pub fn note(&self, n: i64) {
        if self.count.fetch_max(n, std::sync::atomic::Ordering::SeqCst) < n {
            self.grew.notify_one();
        }
    }

    fn after(&self, l: &Lease) -> i64 {
        l.access_ends
            .max(self.count.load(std::sync::atomic::Ordering::SeqCst))
    }
}

pub fn access_ends_seen() -> Option<i64> {
    std::env::var(SEEN_ENDS).ok()?.parse().ok()
}

enum Turn {
    Ours(Taken),
    Written,
    Theirs,
}

async fn try_take(
    st: &dyn LeaseStore,
    holder: &str,
    t: Timing,
    asked: &mut Option<Taken>,
) -> Result<Turn> {
    let last = st.get().await?;
    if last.as_ref().is_some_and(|h| h.lease.holder == holder)
        && let Some(taken) = asked.take()
    {
        return Ok(Turn::Ours(taken));
    }
    let cond = match &last {
        None => Cond::Absent,
        Some(h) if h.lease.released => Cond::Match(h.tag.clone()),
        Some(h) if h.age_ms > t.stale_ms => {
            tracing::warn!(
                "the last hub stopped without handing over; carrying on from its last copy"
            );
            Cond::Match(h.tag.clone())
        }
        Some(_) => return Ok(Turn::Theirs),
    };
    let taken = Taken {
        access_ends: last.as_ref().map_or(0, |h| h.lease.access_ends),
        from: last.map(|h| h.lease.holder).filter(|h| !h.is_empty()),
    };
    let lease = Lease {
        holder: holder.to_string(),
        at: now_ms(),
        released: false,
        access_ends: taken.access_ends,
    };
    *asked = Some(taken);
    Ok(match st.put(&lease, cond).await? {
        Put::Done => Turn::Written,
        Put::Conflict => Turn::Theirs,
    })
}

pub async fn take(st: &dyn LeaseStore, holder: &str, t: Timing) -> Result<Taken> {
    let mut said = false;
    let mut asked = None;
    let mut last_ok = tokio::time::Instant::now();
    loop {
        match try_take(st, holder, t, &mut asked).await {
            Ok(Turn::Ours(taken)) => return Ok(taken),
            Ok(Turn::Written) => {
                last_ok = tokio::time::Instant::now();
                continue;
            }
            Ok(Turn::Theirs) => {
                last_ok = tokio::time::Instant::now();
                if !said {
                    tracing::info!("waiting for the running hub to hand over its data");
                    said = true;
                }
            }
            Err(e) if last_ok.elapsed() >= t.give_up => return Err(e),
            Err(e) => tracing::warn!("couldn't reach the storage lease, trying again: {e:#}"),
        }
        tokio::time::sleep(t.poll).await;
    }
}

async fn renew(st: &dyn LeaseStore, holder: &str) -> Result<std::result::Result<(), String>> {
    let Some(Held { lease: l, tag, .. }) = st.get().await? else {
        return Ok(Err("nobody".into()));
    };
    if l.holder != holder {
        return Ok(Err(l.holder));
    }
    let lease = Lease {
        holder: holder.to_string(),
        at: now_ms(),
        released: false,
        access_ends: st.ends().after(&l),
    };
    match st.put(&lease, Cond::Match(tag)).await? {
        Put::Done => Ok(Ok(())),
        Put::Conflict => bail!("the lease changed while it was being renewed"),
    }
}

pub async fn keep(
    st: &dyn LeaseStore,
    holder: &str,
    t: Timing,
    released: &std::sync::atomic::AtomicBool,
) -> Option<Lost> {
    let mut last_ok = tokio::time::Instant::now();
    loop {
        if released.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        let began = tokio::time::Instant::now();
        let attempt = tokio::time::timeout_at(last_ok + t.give_up, renew(st, holder)).await;
        if released.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        let mut wait = t.retry;
        match attempt {
            Ok(Ok(Ok(()))) => {
                last_ok = began;
                wait = t.renew;
            }
            Ok(Ok(Err(other))) => return Some(Lost::TakenBy(other)),
            Ok(Err(e)) => tracing::warn!("couldn't renew the storage lease: {e:#}"),
            Err(_) => tracing::warn!("renewing the storage lease timed out"),
        }
        if last_ok.elapsed() >= t.give_up {
            return Some(Lost::Unreachable);
        }
        let next = (tokio::time::Instant::now() + wait).min(last_ok + t.give_up);
        tokio::select! {
            () = tokio::time::sleep_until(next) => {}
            () = st.ends().grew.notified() => {}
        }
    }
}

pub async fn holding<T>(
    st: &dyn LeaseStore,
    holder: &str,
    t: Timing,
    work: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let never = std::sync::atomic::AtomicBool::new(false);
    tokio::select! {
        done = work => done,
        lost = keep(st, holder, t, &never) => match lost {
            Some(Lost::TakenBy(other)) => bail!("another hub ({other}) took the storage lease while this one was starting"),
            Some(Lost::Unreachable) => bail!("the storage lease couldn't be renewed while this hub was starting"),
            None => bail!("the storage lease was let go while this hub was starting"),
        },
    }
}

pub async fn release(st: &dyn LeaseStore, holder: &str) -> Result<()> {
    let Some(Held { lease: l, tag, .. }) = st.get().await? else {
        return Ok(());
    };
    if l.holder != holder {
        bail!("another hub holds the lease");
    }
    let lease = Lease {
        holder: holder.to_string(),
        at: now_ms(),
        released: true,
        access_ends: st.ends().after(&l),
    };
    match st.put(&lease, Cond::Match(tag)).await? {
        Put::Done => Ok(()),
        Put::Conflict => bail!("the lease changed while it was being released"),
    }
}

pub fn from_env() -> Result<Option<Arc<Storage>>> {
    let Some(env) = corra_proto::launcher::Storage::from_env().map_err(anyhow::Error::msg)? else {
        return Ok(None);
    };
    for k in ["CORRA_MASTER_KEY", "CORRA_ACCESS_KEY"] {
        if !std::env::var(k).is_ok_and(|v| !v.trim().is_empty()) {
            bail!("with remote storage, set {k}: the hub's disk doesn't last");
        }
    }
    Storage::new(env).map(Some)
}

fn iso_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let num = |from: usize, len: usize| -> Option<i64> { s.get(from..from + len)?.parse().ok() };
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' {
        return None;
    }
    let (y, m, d) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (hh, mm, ss) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + hh) * 60 + mm) * 60_000 + ss * 1000)
}

fn written_ago_ms(answer: &reqwest::header::HeaderMap) -> Option<i64> {
    let at = |name| httpdate::parse_http_date(answer.get(name)?.to_str().ok()?).ok();
    let ago = at(reqwest::header::DATE)?.duration_since(at(reqwest::header::LAST_MODIFIED)?);
    Some(ago.map_or(0, |d| d.as_millis() as i64))
}

impl Storage {
    pub fn new(env: corra_proto::launcher::Storage) -> Result<Arc<Storage>> {
        let bucket = Bucket::new(
            env.endpoint.parse()?,
            UrlStyle::Path,
            env.bucket.clone(),
            env.region.clone(),
        )
        .map_err(|e| anyhow!("storage bucket: {e}"))?;
        Ok(Arc::new(Storage {
            endpoint: env.endpoint,
            bucket_name: env.bucket,
            prefix: env.prefix,
            region: env.region,
            bucket,
            creds: Credentials::new(env.access_key, env.secret_key),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()?,
            ends: AccessEnds::default(),
        }))
    }

    fn lease_key(&self) -> String {
        format!("{}/lease.json", self.prefix)
    }

    fn blob_key(&self, sha256: &str) -> String {
        format!("{}/blobs/{}/{sha256}", self.prefix, &sha256[..2])
    }

    pub(crate) fn blob_upload(&self, sha256: &str, checksum: String, ttl: Duration) -> BlobUpload {
        let key = self.blob_key(sha256);
        let mut put = self.bucket.put_object(Some(&self.creds), &key);
        put.headers_mut()
            .insert("x-amz-checksum-sha256", checksum.clone());
        put.headers_mut().insert("if-none-match", "*");
        BlobUpload {
            url: put.sign(ttl).to_string(),
            headers: vec![
                ("x-amz-checksum-sha256".into(), checksum),
                ("if-none-match".into(), "*".into()),
            ],
        }
    }

    pub(crate) fn blob_download(&self, sha256: &str, ttl: Duration) -> String {
        self.bucket
            .get_object(Some(&self.creds), &self.blob_key(sha256))
            .sign(ttl)
            .to_string()
    }

    pub(crate) async fn put_blob(
        &self,
        http: &reqwest::Client,
        sha256: &str,
        checksum: String,
        body: reqwest::Body,
        size: u64,
    ) -> Result<Wrote> {
        let up = self.blob_upload(sha256, checksum, Duration::from_secs(300));
        let mut req = http
            .put(&up.url)
            .timeout(Duration::from_secs(120 + size / (64 << 10)))
            .header(reqwest::header::CONTENT_LENGTH, size)
            .body(body);
        for (k, v) in &up.headers {
            req = req.header(k, v);
        }
        let r = req.send().await?;
        if r.status().is_success() {
            return Ok(Wrote::Created);
        }
        if matches!(
            r.status(),
            reqwest::StatusCode::PRECONDITION_FAILED | reqwest::StatusCode::CONFLICT
        ) {
            return Ok(Wrote::Existed);
        }
        let status = r.status();
        let body = r.text().await.unwrap_or_default();
        Err(Answered {
            status,
            timed_out: corra_host::bucket_timed_out(status.as_u16(), &body),
        }
        .into())
    }

    pub(crate) async fn checks_sha256(
        &self,
        http: &reqwest::Client,
        wrong: String,
    ) -> Result<bool> {
        let key = format!("{}/checksum-check", self.prefix);
        let mut put = self.bucket.put_object(Some(&self.creds), &key);
        put.headers_mut()
            .insert("x-amz-checksum-sha256", wrong.clone());
        let url = put.sign(Duration::from_secs(300));
        let r = http
            .put(url)
            .header("x-amz-checksum-sha256", wrong)
            .body(&b"corra"[..])
            .send()
            .await?;
        let status = r.status();
        if status == reqwest::StatusCode::BAD_REQUEST {
            let body = r.text().await.unwrap_or_default();
            if body.contains("<Code>BadDigest</Code>") {
                return Ok(true);
            }
            bail!("the storage bucket refused the checksum check for another reason: {body}");
        }
        if !status.is_success() && status != reqwest::StatusCode::NOT_IMPLEMENTED {
            bail!("the storage bucket answered {status} checking it verifies checksums");
        }
        let gone = self
            .bucket
            .delete_object(Some(&self.creds), &key)
            .sign(Duration::from_secs(300));
        if let Err(e) = http.delete(gone).send().await {
            tracing::warn!("couldn't remove the checksum check from the bucket: {e}");
        }
        Ok(false)
    }

    pub(crate) async fn open_blob(
        &self,
        http: &reqwest::Client,
        sha256: &str,
    ) -> Result<Option<impl futures_util::Stream<Item = reqwest::Result<axum::body::Bytes>> + use<>>>
    {
        let r = http
            .get(self.blob_download(sha256, Duration::from_secs(300)))
            .send()
            .await?;
        if r.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !r.status().is_success() {
            bail!("the storage bucket answered {} for a blob", r.status());
        }
        Ok(Some(r.bytes_stream()))
    }

    pub(crate) async fn blob_head(
        &self,
        http: &reqwest::Client,
        sha256: &str,
    ) -> Result<Option<(u64, Option<String>)>> {
        let key = self.blob_key(sha256);
        let mut head = self.bucket.head_object(Some(&self.creds), &key);
        head.headers_mut().insert("x-amz-checksum-mode", "ENABLED");
        let url = head.sign(Duration::from_secs(300));
        let r = http
            .head(url)
            .header("x-amz-checksum-mode", "ENABLED")
            .send()
            .await?;
        if r.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !r.status().is_success() {
            return Err(Answered {
                status: r.status(),
                timed_out: false,
            }
            .into());
        }
        let header = |name: &str| {
            r.headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        };
        let Some(size) = header("content-length").and_then(|v| v.parse().ok()) else {
            bail!("the storage bucket gave a blob no size");
        };
        Ok(Some((size, header("x-amz-checksum-sha256"))))
    }

    pub(crate) async fn list_blobs(
        &self,
        http: &reqwest::Client,
        after: Option<String>,
    ) -> Result<(Vec<Listed>, Option<String>)> {
        let prefix = format!("{}/blobs/", self.prefix);
        let mut list = self.bucket.list_objects_v2(Some(&self.creds));
        list.with_prefix(prefix.as_str());
        list.with_max_keys(1000);
        if let Some(token) = &after {
            list.with_continuation_token(token.as_str());
        }
        let url = list.sign(Duration::from_secs(300));
        let r = http.get(url).send().await?;
        if !r.status().is_success() {
            bail!("the storage bucket answered {} listing blobs", r.status());
        }
        let page = rusty_s3::actions::ListObjectsV2::parse_response(&r.text().await?)
            .map_err(|e| anyhow!("the storage bucket's list of blobs didn't parse: {e}"))?;
        let listed = page
            .contents
            .into_iter()
            .filter_map(|c| {
                Some(Listed {
                    sha256: c.key.rsplit('/').next()?.to_string(),
                    modified_ms: iso_ms(c.last_modified.as_deref()?)?,
                })
            })
            .collect();
        Ok((listed, page.next_continuation_token))
    }

    pub(crate) async fn delete_blob(&self, http: &reqwest::Client, sha256: &str) -> Result<()> {
        let url = self
            .bucket
            .delete_object(Some(&self.creds), &self.blob_key(sha256))
            .sign(Duration::from_secs(300));
        let r = http.delete(url).send().await?;
        if r.status().is_success() || r.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        bail!("the storage bucket answered {} deleting a blob", r.status())
    }

    fn litestream_config(&self, db: &Path) -> String {
        format!(
            "socket:\n  enabled: true\n  path: {SOCKET}\ndbs:\n  - path: {}\n    truncate-page-n: {WAL_TRUNCATE_PAGES}\n    replica:\n      type: s3\n      bucket: {}\n      path: {}/db\n      endpoint: {}\n      region: {}\n      force-path-style: true\n      access-key-id: ${{CORRA_STORAGE_ACCESS_KEY}}\n      secret-access-key: ${{CORRA_STORAGE_SECRET_KEY}}\n",
            db.display(),
            self.bucket_name,
            self.prefix,
            self.endpoint,
            self.region
        )
    }
}

#[async_trait::async_trait]
impl LeaseStore for Storage {
    fn ends(&self) -> &AccessEnds {
        &self.ends
    }

    async fn get(&self) -> Result<Option<Held>> {
        let url = self
            .bucket
            .get_object(Some(&self.creds), &self.lease_key())
            .sign(Duration::from_secs(300));
        let r = self.http.get(url).send().await?;
        if r.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !r.status().is_success() {
            bail!("the storage bucket answered {}", r.status());
        }
        let tag = r
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| anyhow!("the storage bucket gave the lease no ETag"))?
            .to_string();
        let written_ago = written_ago_ms(r.headers());
        let bytes = r.bytes().await?;
        let lease: Lease = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            tracing::warn!("the storage lease file is unreadable ({e}); replacing it");
            Lease {
                holder: String::new(),
                at: 0,
                released: true,
                access_ends: 0,
            }
        });
        let age_ms = written_ago.unwrap_or_else(|| now_ms() - lease.at);
        Ok(Some(Held { lease, tag, age_ms }))
    }

    async fn put(&self, lease: &Lease, cond: Cond) -> Result<Put> {
        let url = self
            .bucket
            .put_object(Some(&self.creds), &self.lease_key())
            .sign(Duration::from_secs(300));
        let req = self.http.put(url).body(serde_json::to_vec(lease)?);
        let req = match cond {
            Cond::Absent => req.header("if-none-match", "*"),
            Cond::Match(tag) => req.header("if-match", tag),
        };
        let r = req.send().await?;
        if r.status() == reqwest::StatusCode::PRECONDITION_FAILED
            || r.status() == reqwest::StatusCode::CONFLICT
        {
            return Ok(Put::Conflict);
        }
        if !r.status().is_success() {
            bail!("the storage bucket answered {}", r.status());
        }
        Ok(Put::Done)
    }
}

fn litestream_bin() -> PathBuf {
    std::env::var_os("CORRA_LITESTREAM")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(|d| d.join("litestream")))
        })
        .unwrap_or_else(|| PathBuf::from("litestream"))
}

pub async fn run_under_litestream(
    st: Arc<Storage>,
    data: &Path,
    told: [(&str, std::ffi::OsString); 4],
    early: crate::starting::Early,
    starting: &crate::starting::Starting,
) -> Result<()> {
    starting.phase("waiting for the storage lease");
    let holder = format!("hold_{}", corra_proto::new_id().simple());
    let taken = take(st.as_ref(), &holder, TIMING).await?;
    let db = data.join("corra.db");
    let config = std::env::temp_dir().join("corra-litestream.yml");
    std::fs::write(&config, st.litestream_config(&db))?;
    starting.phase("restoring the database from the bucket");
    if let Err(e) = holding(
        st.as_ref(),
        &holder,
        TIMING,
        catch_up(data, &config, &taken, &holder, starting),
    )
    .await
    {
        let _ = release(st.as_ref(), &holder).await;
        return Err(e);
    }
    early.stop().await;
    let exe = std::env::current_exe()?;
    tracing::info!("starting the hub under litestream");
    let err = std::process::Command::new(litestream_bin())
        .arg("replicate")
        .arg("-config")
        .arg(&config)
        .arg("-exec")
        .arg(format!("{} serve", exe.display()))
        .envs(told)
        .env(CHILD, "1")
        .env(HOLDER, &holder)
        .env(SEEN_ENDS, taken.access_ends.to_string())
        .exec();
    Err(anyhow!("couldn't start litestream: {err}"))
}

pub async fn catch_up(
    data: &Path,
    config: &Path,
    taken: &Taken,
    holder: &str,
    starting: &crate::starting::Starting,
) -> Result<()> {
    let db = data.join("corra.db");
    if !behind(data, taken)? {
        remember_holder(data, holder)?;
        return restore(config, &db, starting).await;
    }
    tracing::warn!(
        "another hub wrote to the bucket since this one stopped, so its newer data replaces this disk's"
    );
    replace_with_newer(config, &db, starting).await?;
    remember_holder(data, holder)
}

fn behind(data: &Path, taken: &Taken) -> Result<bool> {
    let mine = match std::fs::read_to_string(data.join(LAST_HOLDER)) {
        Ok(mine) => mine,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e).context("reading which hub this disk's data is from"),
    };
    Ok(data.join("corra.db").exists() && taken.from.as_deref().is_some_and(|h| h != mine.trim()))
}

fn remember_holder(data: &Path, holder: &str) -> Result<()> {
    let saved = data.join(LAST_HOLDER);
    let part = data.join(format!("{LAST_HOLDER}.part"));
    std::fs::write(&part, holder)
        .and_then(|()| std::fs::rename(&part, &saved))
        .context("noting which hub this disk's data is from")
}

async fn replace_with_newer(
    config: &Path,
    db: &Path,
    starting: &crate::starting::Starting,
) -> Result<()> {
    let newer = db.with_extension("db.newer");
    remove_database(&newer)?;
    litestream_restore(config, db, &["-o".as_ref(), newer.as_os_str()], starting).await?;
    if !newer.exists() {
        tracing::warn!("the bucket has no copy of the database, so this disk's is kept");
        return Ok(());
    }
    refuse_newer_schema(&newer)?;
    remove_database(db)?;
    std::fs::rename(&newer, db).context("putting the newer database in place")?;
    remove_database(&newer)
}

fn remove_database(db: &Path) -> Result<()> {
    let name = db.file_name().unwrap_or_default().to_string_lossy();
    for suffix in ["", "-wal", "-shm", ".tmp"] {
        let file = db.with_file_name(format!("{name}{suffix}"));
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(e).with_context(|| format!("removing {}", file.display()));
            }
            _ => {}
        }
    }
    let copied = db.with_file_name(format!(".{name}-litestream"));
    match std::fs::remove_dir_all(&copied) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("removing {}", copied.display()))
        }
        _ => Ok(()),
    }
}

fn restored_bytes(db: &Path) -> u64 {
    let Some(dir) = db.parent() else {
        return 0;
    };
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

async fn restore(config: &Path, db: &Path, starting: &crate::starting::Starting) -> Result<()> {
    tracing::info!("restoring the hub's data if needed");
    litestream_restore(config, db, &["-if-db-not-exists".as_ref()], starting).await?;
    refuse_newer_schema(db)
}

fn refuse_newer_schema(db: &Path) -> Result<()> {
    match crate::schema::schema_of(db)? {
        Some(v) if v > crate::schema::SCHEMA_VERSION => Err(crate::schema::NewerDatabase(v).into()),
        _ => Ok(()),
    }
}

async fn litestream_restore(
    config: &Path,
    db: &Path,
    how: &[&std::ffi::OsStr],
    starting: &crate::starting::Starting,
) -> Result<()> {
    let running = tokio::process::Command::new(litestream_bin())
        .arg("restore")
        .arg("-config")
        .arg(config)
        .arg("-if-replica-exists")
        .args(how)
        .arg(db)
        .kill_on_drop(true)
        .output();
    let mut running = std::pin::pin!(running);
    let mut seen = restored_bytes(db);
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let out = loop {
        tokio::select! {
            out = &mut running => break out,
            _ = tick.tick() => {
                let now = tokio::task::spawn_blocking({
                    let db = db.to_path_buf();
                    move || restored_bytes(&db)
                })
                .await?;
                if now != seen {
                    seen = now;
                    starting.tick();
                }
            }
        }
    };
    let out = out.map_err(|e| anyhow!("couldn't start litestream: {e}"))?;
    if !out.status.success() {
        bail!(
            "litestream couldn't restore the hub's data: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

fn stop_litestream() {
    let litestream = std::os::unix::process::parent_id() as i32;
    if litestream > 1 && unsafe { libc::kill(litestream, libc::SIGKILL) } != 0 {
        let why = std::io::Error::last_os_error();
        tracing::error!("couldn't stop litestream, so it may still write to the bucket: {why}");
    }
}

pub fn hold(st: Arc<Storage>) -> String {
    let holder = std::env::var(HOLDER).unwrap_or_default();
    let h = holder.clone();
    tokio::spawn(async move {
        if let Some(lost) = keep(st.as_ref(), &h, TIMING, &RELEASED).await {
            match lost {
                Lost::TakenBy(other) => tracing::error!(
                    "another hub ({other}) holds the storage lease now, so this one stops"
                ),
                Lost::Unreachable => tracing::error!(
                    "the storage lease couldn't be renewed for {}s, so another hub may take over; this one stops",
                    TIMING.give_up.as_secs()
                ),
            }
            stop_litestream();
            std::process::exit(1);
        }
    });
    holder
}

pub async fn hand_over(st: &Storage, holder: &str, data: &Path) {
    RELEASED.store(true, std::sync::atomic::Ordering::SeqCst);
    let synced = tokio::process::Command::new(litestream_bin())
        .args(["sync", "-wait", "-timeout", "20", "-socket", SOCKET])
        .arg(data.join("corra.db"))
        .output()
        .await;
    match synced {
        Ok(o) if o.status.success() => tracing::info!("the hub's last changes are copied"),
        Ok(o) => tracing::warn!(
            "litestream couldn't sync: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ),
        Err(e) => tracing::warn!("litestream couldn't sync: {e}"),
    }
    for attempt in 1..=3 {
        match release(st, holder).await {
            Ok(()) => return,
            Err(e) if attempt == 3 => {
                tracing::warn!("couldn't hand over the storage lease: {e:#}")
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(500)).await,
        }
    }
}
