use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use corra_sign::release::{Policy, SUMS, SUMS_SIG, copy_hashed, sha256_hex, valid_version};

use crate::store::{Blobs, Reading};

pub const FILES: [&str; 4] = ["corra-hub", "corra-runner", "corra-modal", "litestream"];
pub const VERSION_FILE: &str = "VERSION";

pub trait Releases: Send + Sync {
    fn newest(&self) -> Result<String>;
    fn get(&self, version: &str, name: &str) -> Result<Vec<u8>>;
    fn get_optional(&self, version: &str, name: &str) -> Result<Option<Vec<u8>>>;
    fn open(&self, version: &str, name: &str) -> Result<Reading>;
}

const SMALL: u64 = 1 << 20;
const LARGEST: u64 = 1 << 30;

pub struct Http {
    base: String,
    agent: ureq::Agent,
}

impl Http {
    pub fn new(base: &str) -> Http {
        Http {
            base: base.trim_end_matches('/').to_string(),
            agent: crate::http_agent(crate::STALL),
        }
    }

    fn answer(&self, url: &str) -> Result<Option<ureq::http::Response<ureq::Body>>> {
        let r = self
            .agent
            .get(url)
            .call()
            .with_context(|| format!("fetching {url}"))?;
        if r.status() == 404 {
            return Ok(None);
        }
        if !r.status().is_success() {
            bail!("{url} answered {}", r.status());
        }
        Ok(Some(r))
    }

    fn found(&self, url: &str) -> Result<ureq::http::Response<ureq::Body>> {
        self.answer(url)?
            .ok_or_else(|| anyhow!("{url} answered 404 Not Found"))
    }

    fn fetch(&self, url: &str) -> Result<Vec<u8>> {
        Ok(self
            .found(url)?
            .body_mut()
            .with_config()
            .limit(SMALL)
            .read_to_vec()?)
    }

    fn fetch_optional(&self, url: &str) -> Result<Option<Vec<u8>>> {
        match self.answer(url)? {
            Some(mut r) => Ok(Some(r.body_mut().with_config().limit(SMALL).read_to_vec()?)),
            None => Ok(None),
        }
    }
}

impl Releases for Http {
    fn newest(&self) -> Result<String> {
        let body = self.fetch(&format!("{}/latest/download/{VERSION_FILE}", self.base))?;
        let v = String::from_utf8_lossy(&body).trim().to_string();
        if !valid_version(&v) {
            bail!("the newest release names itself {v:?}, which isn't a version");
        }
        Ok(v)
    }

    fn get(&self, version: &str, name: &str) -> Result<Vec<u8>> {
        self.fetch(&format!("{}/download/{version}/{name}", self.base))
    }

    fn get_optional(&self, version: &str, name: &str) -> Result<Option<Vec<u8>>> {
        self.fetch_optional(&format!("{}/download/{version}/{name}", self.base))
    }

    fn open(&self, version: &str, name: &str) -> Result<Reading> {
        let r = self.found(&format!("{}/download/{version}/{name}", self.base))?;
        Ok(Box::new(
            r.into_body().into_with_config().limit(LARGEST).reader(),
        ))
    }
}

fn verified(
    version: &str,
    sums: &[u8],
    sig: Option<&[u8]>,
    policy: &Policy,
    mut hash: impl FnMut(&str) -> Result<Option<String>>,
) -> Result<Option<bool>> {
    policy.verify_hashed(sums, sig, &[])?;
    let mut hashed = vec![(VERSION_FILE, sha256_hex(format!("{version}\n").as_bytes()))];
    for name in FILES {
        let Some(h) = hash(name)? else {
            return Ok(None);
        };
        hashed.push((name, h));
    }
    policy.verify_hashed(sums, sig, &hashed).map(Some)
}

fn save(from: &mut dyn Read, to: &Path) -> Result<String> {
    let mut out = std::fs::File::create(to).with_context(|| format!("writing {}", to.display()))?;
    let hash = copy_hashed(from, &mut out)?;
    out.sync_all()?;
    std::fs::set_permissions(to, std::fs::Permissions::from_mode(0o755))?;
    Ok(hash)
}

fn keep_sums(dir: &Path, sums: &[u8], sig: Option<&[u8]>) -> Result<()> {
    std::fs::write(dir.join(SUMS), sums)?;
    if let Some(sig) = sig {
        std::fs::write(dir.join(SUMS_SIG), sig)?;
    }
    Ok(())
}

fn partial_dir(local: &Path, version: &str) -> PathBuf {
    local.join("releases").join(format!(".{version}.partial"))
}

fn fresh_partial(local: &Path, version: &str) -> Result<PathBuf> {
    let dir = partial_dir(local, version);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

fn finish(local: &Path, version: &str) -> Result<PathBuf> {
    let dir = local_dir(local, version);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(partial_dir(local, version), &dir)?;
    Ok(dir)
}

fn from_blobs(b: &dyn Blobs, local: &Path, version: &str, policy: &Policy) -> Result<Option<bool>> {
    let Some((sums, _)) = b.get(&format!("releases/{version}/{SUMS}"))? else {
        return Ok(None);
    };
    let sig = b
        .get(&format!("releases/{version}/{SUMS_SIG}"))?
        .map(|(x, _)| x);
    let dir = fresh_partial(local, version)?;
    let signed = verified(version, &sums, sig.as_deref(), policy, |name| {
        let Some(mut from) = b.open(&format!("releases/{version}/{name}"))? else {
            return Ok(None);
        };
        save(&mut from, &dir.join(name)).map(Some)
    })?;
    if signed.is_some() {
        keep_sums(&dir, &sums, sig.as_deref())?;
    }
    Ok(signed)
}

fn from_releases(r: &dyn Releases, local: &Path, version: &str, policy: &Policy) -> Result<bool> {
    let sums = r.get(version, SUMS)?;
    let sig = r.get_optional(version, SUMS_SIG)?;
    let dir = fresh_partial(local, version)?;
    let signed = verified(version, &sums, sig.as_deref(), policy, |name| {
        save(&mut r.open(version, name)?, &dir.join(name)).map(Some)
    })?
    .ok_or_else(|| anyhow!("release {version} is missing a file"))?;
    keep_sums(&dir, &sums, sig.as_deref())?;
    Ok(signed)
}

fn upload(b: &dyn Blobs, version: &str, dir: &Path) -> Result<()> {
    for name in FILES.iter().chain([&SUMS_SIG]) {
        let path = dir.join(name);
        if name != &SUMS_SIG || path.exists() {
            b.put_file(&format!("releases/{version}/{name}"), &path)?;
        }
    }
    b.put_file(&format!("releases/{version}/{SUMS}"), &dir.join(SUMS))
}

pub fn local_dir(local: &Path, version: &str) -> PathBuf {
    local.join("releases").join(version)
}

fn verify_dir(dir: &Path, policy: &Policy, version: &str) -> Result<bool> {
    let sums = std::fs::read(dir.join(SUMS))?;
    let sig = match std::fs::read(dir.join(SUMS_SIG)) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    verified(version, &sums, sig.as_deref(), policy, |name| {
        let mut file = std::fs::File::open(dir.join(name))?;
        Ok(Some(copy_hashed(&mut file, &mut std::io::sink())?))
    })?
    .ok_or_else(|| anyhow!("incomplete"))
}

#[derive(Debug, PartialEq)]
pub enum From {
    Disk,
    Bucket,
    Release,
}

#[derive(Debug)]
pub struct Ensured {
    pub dir: PathBuf,
    pub from: From,
    pub signed: bool,
}

pub fn ensure(
    version: &str,
    local: &Path,
    bucket: Option<&dyn Blobs>,
    releases: &dyn Releases,
    policy: &Policy,
) -> Result<Ensured> {
    if !valid_version(version) {
        bail!("{version:?} isn't a version");
    }
    let dir = local_dir(local, version);
    if let Ok(signed) = verify_dir(&dir, policy, version) {
        return Ok(Ensured {
            dir,
            from: From::Disk,
            signed,
        });
    }
    if let Some(b) = bucket {
        match from_blobs(b, local, version, policy) {
            Ok(Some(signed)) => {
                return Ok(Ensured {
                    dir: finish(local, version)?,
                    from: From::Bucket,
                    signed,
                });
            }
            Ok(None) => {}
            Err(e) => crate::log!(
                "the bucket's copy of {version} is no good ({e:#}), so it's fetched again"
            ),
        }
    }
    let signed = match from_releases(releases, local, version, policy) {
        Ok(signed) => signed,
        Err(e) => {
            if let Err(gone) = std::fs::remove_dir_all(partial_dir(local, version))
                && gone.kind() != std::io::ErrorKind::NotFound
            {
                crate::log!("couldn't remove what was fetched of {version}: {gone}");
            }
            return Err(e.context(format!("getting release {version}")));
        }
    };
    if let Some(b) = bucket
        && let Err(e) = upload(b, version, &partial_dir(local, version))
    {
        crate::log!("couldn't keep a copy of {version} in the bucket: {e:#}");
    }
    Ok(Ensured {
        dir: finish(local, version)?,
        from: From::Release,
        signed,
    })
}

pub fn prune(local: &Path, bucket: Option<&dyn Blobs>, keep: &[String]) {
    let gone = |v: &str| !keep.iter().any(|k| k == v);
    if let Ok(rd) = std::fs::read_dir(local.join("releases")) {
        for e in rd.flatten() {
            let Ok(name) = e.file_name().into_string() else {
                continue;
            };
            let version = name
                .strip_prefix('.')
                .and_then(|n| n.strip_suffix(".partial"))
                .unwrap_or(&name);
            if gone(version) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    let Some(b) = bucket else { return };
    match b.dirs("releases") {
        Ok(versions) => {
            for v in versions.iter().filter(|v| gone(v)) {
                for name in [SUMS, SUMS_SIG].iter().chain(FILES.iter()) {
                    if let Err(e) = b.delete(&format!("releases/{v}/{name}")) {
                        crate::log!("couldn't delete {v} from the bucket: {e:#}");
                        break;
                    }
                }
            }
        }
        Err(e) => crate::log!("couldn't list the bucket's releases: {e:#}"),
    }
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use crate::store::Cond;
    use std::sync::Mutex;

    pub fn unsigned() -> Policy {
        Policy::new(corra_sign::generate().unwrap().public, false)
    }

    pub struct Fake {
        pub dir: PathBuf,
        calls: Mutex<Vec<String>>,
    }

    impl Fake {
        pub fn new(dir: &Path) -> Fake {
            Fake {
                dir: dir.to_path_buf(),
                calls: Mutex::new(Vec::new()),
            }
        }

        pub fn publish(&self, version: &str, tamper: Option<&str>) {
            self.publish_signed(version, tamper, None);
        }

        pub fn publish_signed(
            &self,
            version: &str,
            tamper: Option<&str>,
            signer: Option<(&str, &str)>,
        ) {
            self.publish_sized(version, tamper, signer, 0);
        }

        pub fn publish_sized(
            &self,
            version: &str,
            tamper: Option<&str>,
            signer: Option<(&str, &str)>,
            padding: usize,
        ) {
            use std::io::Write;
            let d = self.dir.join(version);
            std::fs::create_dir_all(&d).unwrap();
            let mut sums = String::new();
            for name in FILES {
                let path = d.join(name);
                let mut out = std::fs::File::create(&path).unwrap();
                write!(out, "#!/bin/sh\necho {name} {version}\n").unwrap();
                let chunk = vec![b'#'; 64 << 10];
                let mut left = padding;
                while left > 0 {
                    let n = left.min(chunk.len());
                    out.write_all(&chunk[..n]).unwrap();
                    left -= n;
                }
                drop(out);
                let hash = copy_hashed(
                    &mut std::fs::File::open(&path).unwrap(),
                    &mut std::io::sink(),
                )
                .unwrap();
                sums.push_str(&format!("{hash}  {name}\n"));
                if tamper == Some(name) {
                    let mut out = std::fs::OpenOptions::new()
                        .append(true)
                        .open(&path)
                        .unwrap();
                    out.write_all(b"tampered\n").unwrap();
                }
            }
            sums.push_str(&format!(
                "{}  {}\n",
                sha256_hex(format!("{version}\n").as_bytes()),
                VERSION_FILE
            ));
            std::fs::write(d.join(VERSION_FILE), format!("{version}\n")).unwrap();
            if let Some((pq, ec)) = signer {
                let sig = corra_sign::sign(sums.as_bytes(), pq, ec).unwrap();
                std::fs::write(d.join(SUMS_SIG), sig).unwrap();
            }
            let sums_out = if tamper == Some(SUMS) {
                format!("{sums}# tampered\n")
            } else {
                sums
            };
            std::fs::write(d.join(SUMS), sums_out).unwrap();
            std::fs::write(self.dir.join(VERSION_FILE), version).unwrap();
        }

        pub fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Releases for Fake {
        fn newest(&self) -> Result<String> {
            self.calls.lock().unwrap().push("newest".into());
            Ok(std::fs::read_to_string(self.dir.join(VERSION_FILE))?)
        }

        fn get(&self, version: &str, name: &str) -> Result<Vec<u8>> {
            self.calls.lock().unwrap().push(format!("{version}/{name}"));
            Ok(std::fs::read(self.dir.join(version).join(name))?)
        }

        fn get_optional(&self, version: &str, name: &str) -> Result<Option<Vec<u8>>> {
            self.calls.lock().unwrap().push(format!("{version}/{name}"));
            match std::fs::read(self.dir.join(version).join(name)) {
                Ok(b) => Ok(Some(b)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.into()),
            }
        }

        fn open(&self, version: &str, name: &str) -> Result<Reading> {
            self.calls.lock().unwrap().push(format!("{version}/{name}"));
            Ok(Box::new(std::fs::File::open(
                self.dir.join(version).join(name),
            )?))
        }
    }

    pub struct Gate<B> {
        pub inner: B,
        pub at: String,
        pub reached: Mutex<Option<std::sync::mpsc::Sender<()>>>,
        pub open: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    impl<B> Gate<B> {
        fn pass(&self, key: &str) {
            if key == self.at {
                if let Some(r) = self.reached.lock().unwrap().take() {
                    let _ = r.send(());
                }
                if let Some(o) = self.open.lock().unwrap().take() {
                    let _ = o.recv();
                }
            }
        }
    }

    impl<B: Blobs> Blobs for Gate<B> {
        fn get(&self, key: &str) -> Result<Option<(Vec<u8>, Option<String>)>> {
            self.inner.get(key)
        }

        fn open(&self, key: &str) -> Result<Option<Reading>> {
            self.inner.open(key)
        }

        fn put(&self, key: &str, body: &[u8], cond: Cond) -> Result<crate::store::Put> {
            self.pass(key);
            self.inner.put(key, body, cond)
        }

        fn put_file(&self, key: &str, path: &Path) -> Result<()> {
            self.pass(key);
            self.inner.put_file(key, path)
        }

        fn delete(&self, key: &str) -> Result<()> {
            self.inner.delete(key)
        }

        fn dirs(&self, prefix: &str) -> Result<Vec<String>> {
            self.inner.dirs(prefix)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Fake;
    use super::*;
    use crate::store::{Cond, Disk};
    use std::time::Duration;

    struct Dirs {
        _t: tempfile::TempDir,
        local: PathBuf,
        bucket: Disk,
        releases: Fake,
    }

    fn dirs() -> Dirs {
        let t = tempfile::tempdir().unwrap();
        let local = t.path().join("data/launcher");
        let bucket = Disk::new(&t.path().join("bucket"));
        let releases = Fake::new(&t.path().join("releases"));
        Dirs {
            _t: t,
            local,
            bucket,
            releases,
        }
    }

    fn serve_once(
        body: &'static [u8],
        gap: Duration,
        stall_after: usize,
    ) -> (String, std::sync::mpsc::Sender<()>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (done, finished) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut req = [0u8; 1024];
            assert!(s.read(&mut req).unwrap() > 0);
            write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n",
                body.len()
            )
            .unwrap();
            for (i, b) in body.iter().enumerate() {
                if i == stall_after {
                    assert!(finished.recv().is_err());
                    return;
                }
                s.write_all(&[*b]).unwrap();
                s.flush().unwrap();
                if let Err(std::sync::mpsc::RecvTimeoutError::Disconnected) =
                    finished.recv_timeout(gap)
                {
                    return;
                }
            }
        });
        (base, done)
    }

    #[test]
    fn a_download_fails_only_once_it_stops_moving() {
        let stall = Duration::from_millis(1000);
        let gap = Duration::from_millis(50);
        let body: &[u8] = b"a release arriving bit by bit";
        assert!(gap * body.len() as u32 > stall);
        let get = |stall_after| {
            let (base, _done) = serve_once(body, gap, stall_after);
            let http = Http {
                base,
                agent: crate::http_agent(stall),
            };
            http.get("v", "corra-hub")
        };
        std::thread::scope(|s| {
            let slow = s.spawn(|| get(usize::MAX));
            let stuck = s.spawn(|| get(5));
            assert_eq!(slow.join().unwrap().unwrap(), body);
            assert!(stuck.join().unwrap().is_err());
        });
    }

    #[test]
    fn a_new_version_comes_from_the_release_and_is_kept_in_the_bucket() {
        let d = dirs();
        d.releases.publish("v1", None);
        let got = ensure(
            "v1",
            &d.local,
            Some(&d.bucket),
            &d.releases,
            &testing::unsigned(),
        )
        .unwrap();
        assert_eq!(got.from, From::Release);
        assert!(!got.signed);
        for name in FILES {
            let meta = std::fs::metadata(got.dir.join(name)).unwrap();
            assert_eq!(meta.permissions().mode() & 0o111, 0o111);
            assert!(
                d.bucket
                    .get(&format!("releases/v1/{name}"))
                    .unwrap()
                    .is_some()
            );
        }
        assert!(d.bucket.get("releases/v1/SHA256SUMS").unwrap().is_some());
    }

    #[test]
    fn a_cached_version_needs_no_release_server() {
        let d = dirs();
        d.releases.publish("v1", None);
        ensure(
            "v1",
            &d.local,
            Some(&d.bucket),
            &d.releases,
            &testing::unsigned(),
        )
        .unwrap();
        let before = d.releases.calls().len();
        assert_eq!(
            ensure(
                "v1",
                &d.local,
                Some(&d.bucket),
                &d.releases,
                &testing::unsigned()
            )
            .unwrap()
            .from,
            From::Disk
        );
        std::fs::remove_dir_all(&d.local).unwrap();
        assert_eq!(
            ensure(
                "v1",
                &d.local,
                Some(&d.bucket),
                &d.releases,
                &testing::unsigned()
            )
            .unwrap()
            .from,
            From::Bucket
        );
        assert_eq!(d.releases.calls().len(), before);
    }

    #[test]
    fn without_a_bucket_the_data_folder_is_the_cache() {
        let d = dirs();
        d.releases.publish("v1", None);
        ensure("v1", &d.local, None, &d.releases, &testing::unsigned()).unwrap();
        let before = d.releases.calls().len();
        assert_eq!(
            ensure("v1", &d.local, None, &d.releases, &testing::unsigned())
                .unwrap()
                .from,
            From::Disk
        );
        assert_eq!(d.releases.calls().len(), before);
    }

    #[test]
    fn a_checksum_mismatch_is_refused_and_nothing_is_kept() {
        let d = dirs();
        d.releases.publish("v1", Some("corra-runner"));
        let err = ensure(
            "v1",
            &d.local,
            Some(&d.bucket),
            &d.releases,
            &testing::unsigned(),
        )
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("corra-runner doesn't match its checksum"),
            "{err:#}"
        );
        assert!(!local_dir(&d.local, "v1").exists());
        assert!(d.bucket.get("releases/v1/SHA256SUMS").unwrap().is_none());
    }

    #[test]
    fn a_damaged_copy_on_disk_or_in_the_bucket_is_fetched_again() {
        let d = dirs();
        d.releases.publish("v1", None);
        let got = ensure(
            "v1",
            &d.local,
            Some(&d.bucket),
            &d.releases,
            &testing::unsigned(),
        )
        .unwrap();
        std::fs::write(got.dir.join("corra-hub"), b"half a file").unwrap();
        d.bucket
            .put("releases/v1/corra-hub", b"half a file", Cond::Any)
            .unwrap();
        let got = ensure(
            "v1",
            &d.local,
            Some(&d.bucket),
            &d.releases,
            &testing::unsigned(),
        )
        .unwrap();
        assert_eq!(got.from, From::Release);
        assert!(
            std::fs::read_to_string(got.dir.join("corra-hub"))
                .unwrap()
                .contains("corra-hub v1")
        );
        let (bytes, _) = d.bucket.get("releases/v1/corra-hub").unwrap().unwrap();
        assert!(String::from_utf8(bytes).unwrap().contains("corra-hub v1"));
    }

    fn peak_kib() -> u64 {
        std::fs::read_to_string("/proc/self/status")
            .unwrap()
            .lines()
            .find_map(|l| l.strip_prefix("VmHWM:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
            .unwrap()
    }

    #[test]
    fn a_large_release_is_fetched_without_holding_it_in_memory() {
        let d = dirs();
        d.releases.publish_sized("v1", None, None, 32 << 20);
        let before = peak_kib();
        let got = ensure(
            "v1",
            &d.local,
            Some(&d.bucket),
            &d.releases,
            &testing::unsigned(),
        )
        .unwrap();
        std::fs::remove_dir_all(&d.local).unwrap();
        let again = ensure(
            "v1",
            &d.local,
            Some(&d.bucket),
            &d.releases,
            &testing::unsigned(),
        )
        .unwrap();
        assert_eq!(
            ensure(
                "v1",
                &d.local,
                Some(&d.bucket),
                &d.releases,
                &testing::unsigned()
            )
            .unwrap()
            .from,
            From::Disk
        );
        let grew = peak_kib() - before;
        assert_eq!((got.from, again.from), (From::Release, From::Bucket));
        assert!(
            grew < 16 << 10,
            "fetching a 128 MiB release grew the peak by {grew} KiB"
        );
    }

    #[test]
    fn prune_keeps_only_what_it_is_told() {
        let d = dirs();
        for v in ["v1", "v2", "v3"] {
            d.releases.publish(v, None);
            ensure(
                v,
                &d.local,
                Some(&d.bucket),
                &d.releases,
                &testing::unsigned(),
            )
            .unwrap();
        }
        prune(&d.local, Some(&d.bucket), &["v2".into(), "v3".into()]);
        assert!(!local_dir(&d.local, "v1").exists());
        assert!(local_dir(&d.local, "v2").exists());
        let mut left = d.bucket.dirs("releases").unwrap();
        left.sort();
        assert!(d.bucket.get("releases/v1/corra-hub").unwrap().is_none());
        assert!(d.bucket.get("releases/v3/corra-hub").unwrap().is_some());
        assert!(left.contains(&"v2".to_string()));
    }

    #[test]
    fn prune_spares_the_download_of_a_version_it_keeps() {
        let d = dirs();
        let releases = d.local.join("releases");
        std::fs::create_dir_all(releases.join(".v3.partial")).unwrap();
        std::fs::create_dir_all(releases.join(".v0.partial")).unwrap();
        prune(&d.local, None, &["v2".into(), "v3".into()]);
        assert!(releases.join(".v3.partial").exists());
        assert!(!releases.join(".v0.partial").exists());
    }

    #[test]
    fn a_version_that_isnt_a_plain_name_is_refused() {
        let d = dirs();
        assert!(
            ensure(
                "../../etc",
                &d.local,
                None,
                &d.releases,
                &testing::unsigned()
            )
            .is_err()
        );
        assert!(d.releases.calls().is_empty());
    }

    #[test]
    fn a_signed_release_must_be_the_version_that_was_asked_for() {
        let d = dirs();
        let keys = corra_sign::generate().unwrap();
        let enforce = Policy::new(keys.public.clone(), true);
        d.releases.publish_signed(
            "v0.13.0",
            None,
            Some((&keys.mldsa87_pkcs8_b64, &keys.p384_pkcs8_b64)),
        );
        let from = d.releases.dir.join("v0.13.0");
        let to = d.releases.dir.join("v0.14.0");
        std::fs::create_dir_all(&to).unwrap();
        for entry in std::fs::read_dir(&from).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
        }
        let err = ensure("v0.14.0", &d.local, None, &d.releases, &enforce).unwrap_err();
        assert!(
            format!("{err:#}").contains("VERSION doesn't match"),
            "{err:#}"
        );
        assert!(!local_dir(&d.local, "v0.14.0").exists());
    }

    #[test]
    fn signed_release_verifies_caches_and_rejects_tampering_or_unsigned() {
        let d = dirs();
        let keys = corra_sign::generate().unwrap();
        let enforce = Policy::new(keys.public.clone(), true);
        let adopt = Policy::new(keys.public.clone(), false);

        d.releases.publish("v0", None);
        assert!(ensure("v0", &d.local, Some(&d.bucket), &d.releases, &enforce).is_err());
        let got0 = ensure("v0", &d.local, Some(&d.bucket), &d.releases, &adopt).unwrap();
        assert!(!got0.signed);

        d.releases.publish_signed(
            "v1",
            None,
            Some((&keys.mldsa87_pkcs8_b64, &keys.p384_pkcs8_b64)),
        );
        let got1 = ensure("v1", &d.local, Some(&d.bucket), &d.releases, &enforce).unwrap();
        assert_eq!(got1.from, From::Release);
        assert!(got1.signed);
        assert!(got1.dir.join(SUMS_SIG).exists());
        assert!(
            d.bucket
                .get("releases/v1/SHA256SUMS.sig")
                .unwrap()
                .is_some()
        );

        let from_disk = ensure("v1", &d.local, Some(&d.bucket), &d.releases, &enforce).unwrap();
        assert_eq!(from_disk.from, From::Disk);
        assert!(from_disk.signed);

        std::fs::remove_dir_all(&d.local).unwrap();
        let from_bucket = ensure("v1", &d.local, Some(&d.bucket), &d.releases, &enforce).unwrap();
        assert_eq!(from_bucket.from, From::Bucket);
        assert!(from_bucket.signed);

        std::fs::remove_file(from_bucket.dir.join(SUMS_SIG)).unwrap();
        d.bucket.delete("releases/v1/SHA256SUMS.sig").unwrap();
        let refetched = ensure("v1", &d.local, Some(&d.bucket), &d.releases, &enforce).unwrap();
        assert_eq!(refetched.from, From::Release);

        d.releases.publish_signed(
            "v2",
            Some(SUMS),
            Some((&keys.mldsa87_pkcs8_b64, &keys.p384_pkcs8_b64)),
        );
        assert!(ensure("v2", &d.local, Some(&d.bucket), &d.releases, &adopt).is_err());
        assert!(!local_dir(&d.local, "v2").exists());
    }
}
