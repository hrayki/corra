use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use corra_proto::app::{SpeechDownload, SpeechModel};
use reqwest::StatusCode;
use reqwest::header::RANGE;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

const HOST: &str = "https://huggingface.co";
const STALLED: Duration = Duration::from_secs(20);
const GIVE_UP: Duration = Duration::from_secs(60);
const RETRY: Duration = Duration::from_secs(2);
const TELL_EVERY: Duration = Duration::from_millis(250);
const SPARE_DISK: u64 = 300 << 20;
const WHOLE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, Copy)]
pub struct Kind {
    pub path: &'static str,
    pub file: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    pub memory: u64,
}

pub const NANO: Kind = Kind {
    path: "handy-computer/cohere-transcribe-2.0-nano-gguf/resolve/e964315c3683c5c767418452ccce0819f455ac11",
    file: "cohere-transcribe-2.0-nano-Q4_K_M.gguf",
    size: 334_728_224,
    sha256: "96685bb54510d43e6cd7c729d02931a232466721cc4de3cec5d5d4f3438bcf81",
    memory: 850 << 20,
};

pub const LARGE: Kind = Kind {
    path: "handy-computer/cohere-transcribe-2.0-gguf/resolve/c5ee570b152bafdede71a08da15a10526d889209",
    file: "cohere-transcribe-2.0-Q4_K_M.gguf",
    size: 1_404_711_296,
    sha256: "27ce7f9d9a69bf00353e8d69a17a4a79f070fad993a3e836ab76514589da8890",
    memory: 3500 << 20,
};

pub const QWEN: Kind = Kind {
    path: "handy-computer/Qwen3-ASR-0.6B-gguf/resolve/7e7c69a577fa2725dfedbe34b5e999336e30a19b",
    file: "Qwen3-ASR-0.6B-Q4_K_M.gguf",
    size: 589_560_480,
    sha256: "5b58f32a58ffa2c8783e0b0963485623e286e6272d953dfc9e28bc3447dee0c0",
    memory: 1500 << 20,
};

#[derive(Debug)]
struct Final(String);

impl std::fmt::Display for Final {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Final {}

fn no_use_asking_again(status: StatusCode) -> bool {
    status.is_client_error()
        && ![
            StatusCode::REQUEST_TIMEOUT,
            StatusCode::RANGE_NOT_SATISFIABLE,
            StatusCode::TOO_MANY_REQUESTS,
        ]
        .contains(&status)
}

#[derive(Default)]
struct State {
    getting: Option<SpeechDownload>,
    run: u64,
    task: Option<tokio::task::AbortHandle>,
    error: Option<String>,
}

pub struct Models {
    source: Option<String>,
    dir: PathBuf,
    kinds: [Kind; 3],
    state: Mutex<State>,
}

fn length(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| m.len())
}

fn free_disk(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(path.as_ptr(), &mut st) } == 0)
        .then(|| st.f_bavail as u64 * st.f_frsize as u64)
}

fn mb(bytes: u64) -> String {
    format!("{} MB", bytes.div_ceil(1_000_000))
}

impl Models {
    pub fn new(dir: PathBuf) -> Models {
        let source = std::env::var("CORRA_SPEECH_MODELS")
            .ok()
            .map(|v| v.trim().trim_end_matches('/').to_string())
            .filter(|v| !v.is_empty());
        Models::at(source, dir, [NANO, LARGE, QWEN])
    }

    pub fn at(source: Option<String>, dir: PathBuf, kinds: [Kind; 3]) -> Models {
        Models {
            source,
            dir,
            kinds,
            state: Mutex::default(),
        }
    }

    pub fn kind(&self, model: SpeechModel) -> &Kind {
        &self.kinds[model as usize]
    }

    fn file(&self, model: SpeechModel) -> PathBuf {
        self.dir.join(self.kind(model).file)
    }

    fn part(&self, model: SpeechModel) -> PathBuf {
        self.dir.join(format!("{}.part", self.kind(model).file))
    }

    fn has(&self, model: SpeechModel) -> bool {
        length(&self.file(model)) == self.kind(model).size
    }

    pub fn ready(&self, wanted: SpeechModel) -> Option<(SpeechModel, PathBuf)> {
        std::iter::once(wanted)
            .chain(SpeechModel::ALL)
            .find(|m| self.has(*m))
            .map(|m| (m, self.file(m)))
    }

    pub fn getting(&self) -> Option<SpeechDownload> {
        self.state.lock().unwrap().getting.clone()
    }

    pub fn error(&self) -> Option<String> {
        self.state.lock().unwrap().error.clone()
    }

    pub fn begun(&self, wanted: SpeechModel) -> bool {
        !self.has(wanted) && (length(&self.part(wanted)) > 0 || self.ready(wanted).is_some())
    }

    pub fn get(
        self: &Arc<Self>,
        http: &reqwest::Client,
        wanted: SpeechModel,
        tell: impl Fn() + Send + Sync + 'static,
    ) {
        let mut state = self.state.lock().unwrap();
        if state.getting.as_ref().is_some_and(|d| d.model == wanted) {
            return;
        }
        if let Some(task) = state.task.take() {
            task.abort();
        }
        state.run += 1;
        let run = state.run;
        state.getting = None;
        state.error = None;
        for other in SpeechModel::ALL.into_iter().filter(|m| *m != wanted) {
            self.forget(&self.part(other));
            if self.has(wanted) {
                self.forget(&self.file(other));
            }
        }
        if self.has(wanted) {
            return;
        }
        state.getting = Some(SpeechDownload {
            model: wanted,
            got: length(&self.part(wanted)),
            size: self.kind(wanted).size,
        });
        let (me, http) = (self.clone(), http.clone());
        let task = tokio::spawn(async move {
            let result = me.fetch(&http, wanted, run, &tell).await;
            {
                let mut state = me.state.lock().unwrap();
                if state.run != run {
                    return;
                }
                state.getting = None;
                state.task = None;
                if let Err(e) = &result {
                    tracing::warn!("couldn't download the speech model: {e:#}");
                    state.error = Some(format!("{e:#}"));
                } else {
                    for other in SpeechModel::ALL.into_iter().filter(|m| *m != wanted) {
                        me.forget(&me.file(other));
                    }
                }
            }
            tell();
        });
        state.task = Some(task.abort_handle());
    }

    fn forget(&self, path: &Path) {
        if let Err(e) = std::fs::remove_file(path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("couldn't delete {}: {e}", path.display());
        }
    }

    async fn fetch(
        &self,
        http: &reqwest::Client,
        model: SpeechModel,
        run: u64,
        tell: &(impl Fn() + Send + Sync),
    ) -> Result<()> {
        let (kind, part) = (self.kind(model), self.part(model));
        std::fs::create_dir_all(&self.dir)?;
        let need = kind.size - length(&part).min(kind.size) + SPARE_DISK;
        if let Some(free) = free_disk(&self.dir).filter(|free| *free < need) {
            bail!(
                "it needs {} of free disk on the server, which has {}",
                mb(need),
                mb(free)
            );
        }
        let (mut moved, mut had) = (Instant::now(), length(&part));
        while let Err(e) = self.fetch_some(http, model, run, tell).await {
            let has = length(&part);
            if has != had {
                (moved, had) = (Instant::now(), has);
            }
            if e.is::<Final>() || moved.elapsed() > GIVE_UP {
                return Err(e);
            }
            tracing::info!("the speech model's download stopped, trying again: {e:#}");
            tokio::time::sleep(RETRY).await;
        }
        let (whole, sha256) = (part.clone(), kind.sha256);
        let same = tokio::task::spawn_blocking(move || -> Result<bool> {
            let (mut hash, mut file) = (Sha256::new(), std::fs::File::open(&whole)?);
            let mut some = vec![0u8; 1 << 20];
            loop {
                let n = std::io::Read::read(&mut file, &mut some)?;
                if n == 0 {
                    break;
                }
                hash.update(&some[..n]);
            }
            let hex: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
            Ok(hex == sha256)
        })
        .await??;
        if !same {
            self.forget(&part);
            bail!("the file that arrived isn't the right one");
        }
        tokio::fs::rename(&part, self.file(model)).await?;
        Ok(())
    }

    fn note(&self, run: u64, got: u64) {
        let mut state = self.state.lock().unwrap();
        if state.run == run
            && let Some(getting) = state.getting.as_mut()
        {
            getting.got = got;
        }
    }

    async fn fetch_some(
        &self,
        http: &reqwest::Client,
        model: SpeechModel,
        run: u64,
        tell: &(impl Fn() + Send + Sync),
    ) -> Result<()> {
        let (kind, part) = (self.kind(model), &self.part(model));
        let mut got = length(part);
        if got == kind.size {
            return Ok(());
        }
        let url = match &self.source {
            Some(source) => format!("{source}/{}", kind.file),
            None => format!("{HOST}/{}/{}", kind.path, kind.file),
        };
        let asked = http
            .get(&url)
            .timeout(WHOLE)
            .header(RANGE, format!("bytes={got}-"))
            .send();
        let mut resp = tokio::time::timeout(STALLED, asked)
            .await
            .map_err(|_| anyhow!("no answer from the server with the speech models"))?
            .context("couldn't reach the server with the speech models")?;
        let mut to = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(part)
            .await?;
        match resp.status() {
            StatusCode::PARTIAL_CONTENT => {
                to.seek(std::io::SeekFrom::End(0)).await?;
            }
            StatusCode::OK | StatusCode::RANGE_NOT_SATISFIABLE => {
                to.set_len(0).await?;
                got = 0;
            }
            _ => {}
        }
        if !resp.status().is_success() {
            let why = format!(
                "the server with the speech models answered {}",
                resp.status()
            );
            if no_use_asking_again(resp.status()) {
                return Err(Final(why).into());
            }
            bail!(why);
        }
        let mut told = Instant::now();
        self.note(run, got);
        tell();
        while got < kind.size {
            let chunk = tokio::time::timeout(STALLED, resp.chunk())
                .await
                .map_err(|_| anyhow!("the download stopped moving"))??;
            let Some(chunk) = chunk else {
                to.flush().await?;
                bail!("the download was cut off");
            };
            if got + chunk.len() as u64 > kind.size {
                to.set_len(0).await?;
                return Err(Final("the file that arrived isn't the right one".into()).into());
            }
            to.write_all(&chunk).await?;
            got += chunk.len() as u64;
            self.note(run, got);
            if told.elapsed() > TELL_EVERY {
                told = Instant::now();
                tell();
            }
        }
        to.flush().await?;
        to.sync_all().await?;
        Ok(())
    }
}
