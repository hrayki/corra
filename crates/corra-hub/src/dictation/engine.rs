use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use rust_embed::Embed;
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use super::own::Ear;
use super::voice::RATE;

const IDLE: Duration = Duration::from_secs(5 * 60);
const TO_START: Duration = Duration::from_secs(60);
const SPARE_TO_ANSWER: f32 = 3.0;
const TIMES_AS_LONG: f32 = 3.0;
const MOST_THREADS: usize = 4;
const LEAST_TIMED: usize = RATE;

#[derive(Embed)]
#[folder = "../../helpers/speech/dist"]
#[allow_missing = true]
struct Programs;

fn level() -> Option<&'static str> {
    #[cfg(target_arch = "x86_64")]
    {
        let all = |has: &[bool]| has.iter().all(|h| *h);
        let v2 = is_x86_feature_detected!("sse4.2");
        let v3 = all(&[
            v2,
            is_x86_feature_detected!("avx2"),
            is_x86_feature_detected!("bmi2"),
            is_x86_feature_detected!("fma"),
            is_x86_feature_detected!("f16c"),
        ]);
        let v4 = all(&[
            v3,
            is_x86_feature_detected!("avx512f"),
            is_x86_feature_detected!("avx512bw"),
            is_x86_feature_detected!("avx512cd"),
            is_x86_feature_detected!("avx512dq"),
            is_x86_feature_detected!("avx512vl"),
            is_x86_feature_detected!("avx512vbmi"),
            is_x86_feature_detected!("avx512vnni"),
        ]);
        [(v4, "v4"), (v3, "v3"), (v2, "v2")]
            .into_iter()
            .find_map(|(has, level)| has.then_some(level))
    }
    #[cfg(not(target_arch = "x86_64"))]
    None
}

pub enum Program {
    At(PathBuf),
    Packed(PathBuf),
}

impl Program {
    pub fn new(dir: &Path) -> Program {
        match std::env::var_os("CORRA_SPEECH_BIN").filter(|v| !v.is_empty()) {
            Some(path) => Program::At(path.into()),
            None => Program::Packed(dir.to_path_buf()),
        }
    }

    fn packed() -> Result<(String, rust_embed::EmbeddedFile)> {
        let level = level().context("this server's processor is too old for dictation")?;
        let name = format!("corra-speech-{level}");
        let file = Programs::get(&format!("{name}.gz"))
            .context("this build of Corra was made without dictation")?;
        Ok((name, file))
    }

    pub fn missing(&self) -> Option<String> {
        match self {
            Program::At(_) => None,
            Program::Packed(_) => Program::packed().err().map(|e| e.to_string()),
        }
    }

    fn unpacked(&self) -> Result<PathBuf> {
        let dir = match self {
            Program::At(path) => return Ok(path.clone()),
            Program::Packed(dir) => dir,
        };
        let (name, file) = Program::packed()?;
        let hash = file.metadata.sha256_hash();
        let mark: String = hash[..6].iter().map(|b| format!("{b:02x}")).collect();
        let to = dir.join(format!("{name}-{mark}"));
        if to.exists() {
            return Ok(to);
        }
        std::fs::create_dir_all(dir)?;
        for old in std::fs::read_dir(dir)?.flatten() {
            if old
                .file_name()
                .to_string_lossy()
                .starts_with("corra-speech-")
            {
                std::fs::remove_file(old.path())?;
            }
        }
        let mut out = tempfile::NamedTempFile::new_in(dir)?;
        std::io::copy(&mut flate2::read::GzDecoder::new(&file.data[..]), &mut out)?;
        std::fs::set_permissions(
            out.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )?;
        out.as_file().sync_all()?;
        out.into_temp_path().persist(&to)?;
        Ok(to)
    }
}

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    ready: bool,
    #[serde(default)]
    id: u32,
    #[serde(default)]
    ms: u64,
    #[serde(default)]
    cut: bool,
    text: Option<String>,
    error: Option<String>,
}

pub struct Heard {
    pub text: String,
    pub cut: bool,
}

fn seconds(pcm: &[i16]) -> f32 {
    pcm.len() as f32 / RATE as f32
}

impl Answer {
    fn speed(&self, pcm: &[i16]) -> f32 {
        seconds(pcm) / (self.ms.max(1) as f32 / 1000.0)
    }
}

struct Running {
    model: PathBuf,
    child: Child,
    to: ChildStdin,
    from: Lines<BufReader<ChildStdout>>,
    complaint: Arc<Mutex<String>>,
    asked: u32,
}

impl Running {
    async fn answer(&mut self) -> Result<Answer> {
        match self.from.next_line().await? {
            Some(line) => serde_json::from_str(&line)
                .with_context(|| format!("the speech program said {line:?}")),
            None => {
                let status = self.child.wait().await?;
                let why = self.complaint.lock().unwrap().clone();
                bail!("the speech program stopped ({status}): {why}")
            }
        }
    }

    async fn ask(
        &mut self,
        pcm: &[i16],
        language: Option<&str>,
        words: &[String],
    ) -> Result<Answer> {
        self.asked += 1;
        let words = words.join("\n");
        let mut head = [0u8; 20];
        head[..4].copy_from_slice(&self.asked.to_le_bytes());
        head[4..8].copy_from_slice(&u32::try_from(pcm.len())?.to_le_bytes());
        let language = language.unwrap_or_default().as_bytes();
        head[8..8 + language.len().min(7)].copy_from_slice(&language[..language.len().min(7)]);
        head[16..].copy_from_slice(&u32::try_from(words.len())?.to_le_bytes());
        let sound: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
        self.to.write_all(&head).await?;
        self.to.write_all(words.as_bytes()).await?;
        self.to.write_all(&sound).await?;
        self.to.flush().await?;
        loop {
            let answer = self.answer().await?;
            if answer.id == self.asked {
                return Ok(answer);
            }
        }
    }
}

pub struct Engine {
    program: Program,
    threads: usize,
    running: tokio::sync::Mutex<Option<Running>>,
    used: Mutex<Instant>,
    speed: Mutex<f32>,
}

impl Engine {
    pub fn new(program: Program, cores: usize) -> Engine {
        Engine {
            program,
            threads: cores.clamp(1, MOST_THREADS),
            running: tokio::sync::Mutex::new(None),
            used: Mutex::new(Instant::now()),
            speed: Mutex::new(1.0),
        }
    }

    pub fn missing(&self) -> Option<String> {
        self.program.missing()
    }

    pub fn speed(&self) -> f32 {
        *self.speed.lock().unwrap()
    }

    fn patience(&self, pcm: &[i16]) -> Duration {
        let expected = seconds(pcm) / self.speed();
        Duration::from_secs_f32(SPARE_TO_ANSWER + TIMES_AS_LONG * expected)
    }

    fn start(&self, model: &Path) -> Result<Running> {
        let program = self.program.unpacked()?;
        let mut child = Command::new(&program)
            .arg(model)
            .arg(self.threads.to_string())
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("couldn't start {}", program.display()))?;
        let missing = || anyhow!("the speech program has no pipes");
        let to = child.stdin.take().ok_or_else(missing)?;
        let from = BufReader::new(child.stdout.take().ok_or_else(missing)?).lines();
        let mut said = BufReader::new(child.stderr.take().ok_or_else(missing)?).lines();
        let complaint = Arc::new(Mutex::new(String::new()));
        let last = complaint.clone();
        tokio::spawn(async move {
            while let Ok(Some(line)) = said.next_line().await {
                *last.lock().unwrap() = line;
            }
        });
        Ok(Running {
            model: model.to_path_buf(),
            child,
            to,
            from,
            complaint,
            asked: 0,
        })
    }

    async fn started<'a>(
        self: &Arc<Self>,
        running: &'a mut Option<Running>,
        model: &Path,
    ) -> Result<&'a mut Running> {
        *self.used.lock().unwrap() = Instant::now();
        let alive = running
            .as_mut()
            .is_some_and(|r| r.model == model && matches!(r.child.try_wait(), Ok(None)));
        if !alive {
            *running = None;
            let mut new = self.start(model)?;
            let ready = tokio::time::timeout(TO_START, new.answer())
                .await
                .map_err(|_| anyhow!("the speech model took too long to open"))??;
            if !ready.ready {
                bail!("the speech program didn't say it's ready");
            }
            let quiet = [0; RATE];
            let timed = tokio::time::timeout(TO_START, new.ask(&quiet, None, &[]))
                .await
                .map_err(|_| {
                    anyhow!("the speech model took too long over a second of silence")
                })??;
            if let Some(e) = timed.error {
                bail!("the speech model failed on a second of silence: {e}");
            }
            *self.speed.lock().unwrap() = timed.speed(&quiet);
            *running = Some(new);
            self.stop_when_idle();
        }
        running.as_mut().context("the speech program is running")
    }

    fn stop_when_idle(self: &Arc<Self>) {
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(IDLE / 5).await;
                let Some(me) = me.upgrade() else { return };
                let mut running = me.running.lock().await;
                if running.is_none() {
                    return;
                }
                if me.used.lock().unwrap().elapsed() >= IDLE {
                    *running = None;
                    return;
                }
            }
        });
    }

    pub async fn warm(self: &Arc<Self>, model: &Path) -> Result<()> {
        let mut running = self.running.lock().await;
        self.started(&mut running, model).await.map(|_| ())
    }

    pub async fn hear(
        self: &Arc<Self>,
        model: PathBuf,
        pcm: Vec<i16>,
        language: Option<String>,
        ear: Arc<Ear>,
    ) -> Result<Heard> {
        let me = self.clone();
        let heard = async move {
            let language = language.as_deref();
            let heard = me.hear_whole(&model, &pcm, language, ear.told()).await?;
            if !ear.recited(&heard.text) {
                return Ok(heard);
            }
            tracing::info!(
                "the speech model recited the names it was told, so it hears that again without them"
            );
            me.hear_whole(&model, &pcm, language, &[]).await
        };
        tokio::spawn(heard).await?
    }

    async fn hear_whole(
        self: &Arc<Self>,
        model: &Path,
        pcm: &[i16],
        language: Option<&str>,
        words: &[String],
    ) -> Result<Heard> {
        let mut running = self.running.lock().await;
        let mut tries = 1;
        loop {
            let asked = async {
                let r = self.started(&mut running, model).await?;
                tokio::time::timeout(self.patience(pcm) * tries, r.ask(pcm, language, words))
                    .await
                    .map_err(|_| anyhow!("the speech model took too long"))?
            }
            .await;
            *self.used.lock().unwrap() = Instant::now();
            match asked {
                Ok(Answer { error: Some(e), .. }) => bail!("the speech model failed: {e}"),
                Ok(answer) => {
                    if pcm.len() >= LEAST_TIMED {
                        let mut known = self.speed.lock().unwrap();
                        *known = *known * 0.6 + answer.speed(pcm) * 0.4;
                    }
                    return Ok(Heard {
                        text: answer.text.unwrap_or_default(),
                        cut: answer.cut,
                    });
                }
                Err(e) => {
                    *running = None;
                    if tries == 2 {
                        return Err(e);
                    }
                    tries = 2;
                    tracing::warn!("starting the speech program again: {e:#}");
                }
            }
        }
    }
}
