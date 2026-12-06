mod control;
mod fetch;
mod state;
mod store;

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use control::{Ask, Event};
use fetch::{Http, Releases};
use state::{Run, State, Verdict, valid_version};
use store::{Blobs, BucketEnv, Disk, S3};

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { eprintln!("launcher: {}", format!($($t)*)) };
}

pub const RELEASES: &str = "https://github.com/hrayki/corra/releases";
const STOP_WAIT: Duration = Duration::from_secs(45);
const TICK: Duration = Duration::from_millis(200);
const TAIL: usize = 40;
const FETCH_WITHIN: Duration = Duration::from_secs(600);
const NEWER_DATABASE: i32 = 65;
const TOO_OLD: &str = "its database was changed by a newer version, and the hub can't roll back past a database change";

pub fn http_agent() -> ureq::Agent {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(600)))
        .user_agent("corra-launcher")
        .build()
        .into()
}

struct Config {
    data: PathBuf,
    local: PathBuf,
    releases: String,
    bucket: Option<BucketEnv>,
    probe: SocketAddr,
    socket: PathBuf,
    litestream: Option<PathBuf>,
}

fn env(k: &str) -> Option<String> {
    std::env::var(k)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn probe_addr() -> Result<SocketAddr> {
    let mut a: SocketAddr = match (env("CORRA_LISTEN"), env("PORT")) {
        (Some(l), _) => l
            .parse()
            .context("CORRA_LISTEN must be an address like 0.0.0.0:8080")?,
        (None, Some(p)) => SocketAddr::from((
            [127, 0, 0, 1],
            p.parse().context("PORT must be a port number")?,
        )),
        (None, None) => SocketAddr::from(([127, 0, 0, 1], 7810)),
    };
    if a.ip().is_unspecified() {
        a.set_ip(if a.is_ipv4() {
            std::net::Ipv4Addr::LOCALHOST.into()
        } else {
            std::net::Ipv6Addr::LOCALHOST.into()
        });
    }
    Ok(a)
}

impl Config {
    fn from_env() -> Result<Config> {
        let data = PathBuf::from(env("CORRA_DATA").unwrap_or_else(|| "./data".into()));
        std::fs::create_dir_all(&data).with_context(|| format!("creating {}", data.display()))?;
        let data = data.canonicalize()?;
        let names = [
            "CORRA_STORAGE_ENDPOINT",
            "CORRA_STORAGE_BUCKET",
            "CORRA_STORAGE_ACCESS_KEY",
            "CORRA_STORAGE_SECRET_KEY",
        ];
        let vals: Vec<Option<String>> = names.iter().map(|n| env(n)).collect();
        let bucket = if vals.iter().all(Option::is_none) {
            None
        } else if vals.iter().any(Option::is_none) {
            bail!(
                "set all of {} for remote storage, or none",
                names.join(", ")
            );
        } else {
            let v: Vec<String> = vals.into_iter().flatten().collect();
            Some(BucketEnv {
                endpoint: v[0].clone(),
                bucket: v[1].clone(),
                access_key: v[2].clone(),
                secret_key: v[3].clone(),
                region: env("CORRA_STORAGE_REGION").unwrap_or_else(|| "auto".into()),
                prefix: env("CORRA_STORAGE_PREFIX").unwrap_or_else(|| "corra".into()),
            })
        };
        let litestream = env("CORRA_LITESTREAM").map(PathBuf::from).or_else(|| {
            let beside = std::env::current_exe().ok()?.parent()?.join("litestream");
            beside.exists().then_some(beside)
        });
        Ok(Config {
            local: data.join("launcher"),
            data,
            releases: env("CORRA_RELEASES").unwrap_or_else(|| RELEASES.into()),
            bucket,
            probe: probe_addr()?,
            socket: std::env::temp_dir()
                .join(format!("corra-launcher-{}.sock", std::process::id())),
            litestream,
        })
    }
}

fn block_signals() -> libc::sigset_t {
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in [
            libc::SIGTERM,
            libc::SIGINT,
            libc::SIGQUIT,
            libc::SIGHUP,
            libc::SIGCHLD,
        ] {
            libc::sigaddset(&mut set, s);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    }
}

fn hub_command(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.process_group(0);
    unsafe {
        cmd.pre_exec(|| {
            let mut none: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut none);
            libc::pthread_sigmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
            Ok(())
        });
    }
    cmd
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn describe(status: i32) -> String {
    if libc::WIFEXITED(status) {
        format!("exited with status {}", libc::WEXITSTATUS(status))
    } else if libc::WIFSIGNALED(status) {
        format!("was killed by signal {}", libc::WTERMSIG(status))
    } else {
        format!("stopped ({status})")
    }
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

type Tail = Arc<Mutex<VecDeque<String>>>;

fn tee(from: impl Read + Send + 'static, mut to: impl Write + Send + 'static, tail: Tail) {
    std::thread::spawn(move || {
        let mut r = BufReader::new(from);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match r.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => return,
                Ok(_) => {
                    let _ = to.write_all(&buf);
                    let _ = to.flush();
                    let line = strip_ansi(String::from_utf8_lossy(&buf).trim_end());
                    let line: String = line.chars().take(400).collect();
                    let mut t = tail.lock().unwrap();
                    if t.len() == TAIL {
                        t.pop_front();
                    }
                    t.push_back(line);
                }
            }
        }
    });
}

#[derive(Debug, PartialEq)]
struct Health {
    version: Option<String>,
    schema: Option<i64>,
}

fn probe(addr: SocketAddr) -> Option<Health> {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(1)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    s.set_write_timeout(Some(Duration::from_secs(2))).ok()?;
    s.write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .ok()?;
    let mut got = Vec::new();
    let mut buf = [0u8; 1024];
    while got.len() < 16 << 10 && !got.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => got.extend_from_slice(&buf[..n]),
        }
    }
    parse_health(&String::from_utf8_lossy(&got))
}

fn parse_health(text: &str) -> Option<Health> {
    let head = text.split("\r\n\r\n").next()?;
    let mut lines = head.split("\r\n");
    let status = lines.next()?.split_whitespace().nth(1)?;
    if status != "200" {
        return None;
    }
    let mut h = Health {
        version: None,
        schema: None,
    };
    for l in lines {
        let Some((k, v)) = l.split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        if k.eq_ignore_ascii_case("x-corra-version") {
            h.version = Some(v.to_string());
        } else if k.eq_ignore_ascii_case("x-corra-schema") {
            h.schema = v.parse().ok();
        }
    }
    Some(h)
}

fn backoff(n: u32) -> Duration {
    Duration::from_secs((2u64 << n.min(5)).min(60))
}

struct Child {
    pid: i32,
    tail: Tail,
}

fn lines(tail: &Tail) -> Vec<String> {
    tail.lock().unwrap().iter().cloned().collect()
}

struct Fetch {
    version: String,
    since: Instant,
    waiting: Vec<Sender<Value>>,
    late: bool,
}

impl Fetch {
    fn overdue(&mut self, now: Instant) -> bool {
        if !self.late && now.duration_since(self.since) >= FETCH_WITHIN {
            self.late = true;
            let msg = json!({ "error": format!(
                "{} took more than {} minutes to download, so the hub didn't switch",
                self.version,
                FETCH_WITHIN.as_secs() / 60
            ) });
            for w in self.waiting.drain(..) {
                let _ = w.send(msg.clone());
            }
        }
        self.late
    }
}

enum Got {
    Term,
    Exit(i32, i32),
    Event(Event),
    Nothing,
}

enum Outcome {
    Stopped,
    Switched,
    Failed(String, Vec<String>),
    Refused(Vec<String>),
    Exited(Duration),
}

struct Launcher {
    cfg: Config,
    sigs: libc::sigset_t,
    rx: Receiver<Event>,
    tx: Sender<Event>,
    releases: Arc<dyn Releases>,
    bucket: Option<Arc<dyn Blobs>>,
    state: Arc<dyn Blobs>,
    st: State,
    keys: Option<corra_sign::PublicKeys>,
    require_signed: bool,
    term: bool,
    exits: VecDeque<(i32, i32)>,
    fetching: Option<Fetch>,
}

impl Launcher {
    fn next(&mut self, timeout: Duration) -> Got {
        let deadline = Instant::now() + timeout;
        loop {
            loop {
                let mut status = 0;
                let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
                if pid <= 0 {
                    break;
                }
                self.exits.push_back((pid, status));
            }
            if let Some((pid, status)) = self.exits.pop_front() {
                return Got::Exit(pid, status);
            }
            if let Ok(e) = self.rx.try_recv() {
                return Got::Event(e);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Got::Nothing;
            }
            let wait = left.min(TICK);
            let ts = libc::timespec {
                tv_sec: wait.as_secs() as libc::time_t,
                tv_nsec: wait.subsec_nanos() as libc::c_long,
            };
            let sig = unsafe { libc::sigtimedwait(&self.sigs, std::ptr::null_mut(), &ts) };
            if matches!(sig, libc::SIGTERM | libc::SIGINT | libc::SIGQUIT) && !self.term {
                self.term = true;
                log!("stopping");
                return Got::Term;
            }
        }
    }

    fn status(&self, running: Option<&str>) -> Value {
        json!({ "running": running, "state": self.st })
    }

    fn refuse(&mut self, e: Event, why: &str) {
        match e {
            Event::Ask(Ask::Status, reply) => {
                let _ = reply.send(self.status(None));
            }
            Event::Ask(Ask::Switch { .. }, reply) => {
                let _ = reply.send(json!({ "error": why }));
            }
            Event::Fetched(v, r) => {
                self.fetched(v, r, false);
            }
        }
    }

    fn pause(&mut self, d: Duration) -> bool {
        let until = Instant::now() + d;
        while Instant::now() < until {
            match self.next(until.saturating_duration_since(Instant::now())) {
                Got::Term => return false,
                Got::Event(e) => self.refuse(e, "the hub is starting; try again in a moment"),
                Got::Exit(..) | Got::Nothing => {}
            }
        }
        !self.term
    }

    fn wait_for<T: Send + 'static>(&mut self, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        loop {
            if let Ok(v) = rx.try_recv() {
                return Some(v);
            }
            if self.term {
                return None;
            }
            match self.next(TICK) {
                Got::Term => return None,
                Got::Event(e) => self.refuse(e, "the hub is starting; try again in a moment"),
                Got::Exit(..) | Got::Nothing => {}
            }
        }
    }

    fn retry<T: Send + 'static>(
        &mut self,
        what: &str,
        f: impl Fn() -> Result<T> + Send + Sync + 'static,
    ) -> Option<T> {
        let f = Arc::new(f);
        let mut n = 0;
        loop {
            if self.term {
                return None;
            }
            let g = f.clone();
            match self.wait_for(move || g())? {
                Ok(v) => return Some(v),
                Err(e) => {
                    let wait = backoff(n);
                    log!(
                        "couldn't {what}: {e:#}; trying again in {}s",
                        wait.as_secs()
                    );
                    n += 1;
                    if !self.pause(wait) {
                        return None;
                    }
                }
            }
        }
    }

    fn spawn(&self, version: &str, dir: &Path) -> Result<Child> {
        let mut cmd = hub_command(&dir.join("corra-hub"));
        cmd.arg("serve")
            .env("CORRA_DATA", &self.cfg.data)
            .env("CORRA_RUNNER_BIN", dir.join("corra-runner"))
            .env("CORRA_MODAL_HELPER", dir.join("corra-modal"))
            .env("CORRA_LAUNCHER", &self.cfg.socket)
            .env("CORRA_RELEASES", &self.cfg.releases)
            .env_remove("CORRA_STORAGE_CHILD")
            .env_remove("CORRA_STORAGE_HOLDER")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(l) = &self.cfg.litestream {
            cmd.env("CORRA_LITESTREAM", l);
        }
        let mut child = cmd.spawn().with_context(|| format!("starting {version}"))?;
        let tail: Tail = Arc::new(Mutex::new(VecDeque::new()));
        if let Some(o) = child.stdout.take() {
            tee(o, std::io::stdout(), tail.clone());
        }
        if let Some(e) = child.stderr.take() {
            tee(e, std::io::stderr(), tail.clone());
        }
        log!("started hub {version} (pid {})", child.id());
        Ok(Child {
            pid: child.id() as i32,
            tail,
        })
    }

    fn stop(&mut self, child: &Child) -> i32 {
        unsafe { libc::kill(child.pid, libc::SIGTERM) };
        let mut until = Instant::now() + STOP_WAIT;
        let mut killed = false;
        loop {
            match self.next(TICK) {
                Got::Exit(pid, status) if pid == child.pid => {
                    unsafe { libc::kill(-child.pid, libc::SIGKILL) };
                    return status;
                }
                Got::Event(e) => self.refuse(e, "the hub is stopping"),
                _ => {}
            }
            if Instant::now() >= until {
                if killed {
                    log!("hub pid {} won't go; leaving it", child.pid);
                    return -1;
                }
                log!(
                    "the hub didn't stop within {}s, so it's killed",
                    STOP_WAIT.as_secs()
                );
                unsafe { libc::kill(-child.pid, libc::SIGKILL) };
                killed = true;
                until = Instant::now() + Duration::from_secs(10);
            }
        }
    }

    fn verify_policy(&self) -> fetch::VerifyPolicy {
        match &self.keys {
            None => fetch::VerifyPolicy::None,
            Some(k) if self.require_signed || self.st.signed_only => {
                fetch::VerifyPolicy::Enforce(k.clone())
            }
            Some(k) => fetch::VerifyPolicy::AdoptOnFirstSigned(k.clone()),
        }
    }

    fn fetched(
        &mut self,
        version: String,
        r: std::result::Result<bool, String>,
        live: bool,
    ) -> bool {
        let Some(mut f) = self.fetching.take() else {
            return false;
        };
        if f.version != version {
            self.fetching = Some(f);
            return false;
        }
        if f.overdue(Instant::now()) {
            log!("{version} came after the hub gave up on it, so it isn't switched to");
            return false;
        }
        let answer = match r {
            Err(e) => Err(e),
            Ok(_) if !live => Err("the hub stopped while the new version was downloading".into()),
            Ok(signed) => store::update(&*self.state, |s| {
                if signed {
                    s.mark_signed();
                }
                s.switch(&version);
            })
            .map(|(st, _)| self.st = st)
            .map_err(|e| format!("couldn't record the new version: {e:#}")),
        };
        let ok = answer.is_ok();
        let msg = match answer {
            Ok(()) => json!({ "ok": true }),
            Err(e) => json!({ "error": e }),
        };
        for w in f.waiting {
            let _ = w.send(msg.clone());
        }
        ok
    }

    fn keep(&self) -> Vec<String> {
        let mut keep = self.st.keep();
        keep.extend(self.fetching.as_ref().map(|f| f.version.clone()));
        keep
    }

    fn confirm(&mut self, version: &str) -> Result<()> {
        let (st, _) = store::update(&*self.state, |s| s.confirm(version))?;
        self.st = st;
        log!("hub {version} stayed up, so it's kept");
        fetch::prune(&self.cfg.local, self.bucket.as_deref(), &self.keep());
        Ok(())
    }

    fn saw_schema(&mut self, version: &str, schema: i64) {
        if self.st.schemas.get(version) == Some(&schema) {
            return;
        }
        match store::update(&*self.state, |s| s.saw_schema(version, schema)) {
            Ok((st, _)) => self.st = st,
            Err(e) => log!("couldn't record {version}'s database schema: {e:#}"),
        }
    }

    fn ask_switch(&mut self, version: String, running: &str, reply: Sender<Value>) {
        if !valid_version(&version) {
            let _ = reply.send(json!({ "error": format!("{version:?} isn't a version") }));
            return;
        }
        if version == running {
            let _ = reply.send(json!({ "error": format!("the hub already runs {version}") }));
            return;
        }
        if let Some((theirs, ours)) = self.st.crosses_schema(running, &version) {
            let _ = reply.send(json!({ "error": format!(
                "the hub can't roll back to {version}: {running} changed the database to schema {ours}, and {version} only knows schema {theirs}"
            ) }));
            return;
        }
        match &mut self.fetching {
            Some(f) if f.version == version => {
                if f.late {
                    f.late = false;
                    f.since = Instant::now();
                }
                f.waiting.push(reply);
                return;
            }
            Some(f) => {
                let _ = reply
                    .send(json!({ "error": format!("the hub is already getting {}", f.version) }));
                return;
            }
            None => {}
        }
        self.fetching = Some(Fetch {
            version: version.clone(),
            since: Instant::now(),
            waiting: vec![reply],
            late: false,
        });
        let (local, bucket, releases, policy, tx) = (
            self.cfg.local.clone(),
            self.bucket.clone(),
            self.releases.clone(),
            self.verify_policy(),
            self.tx.clone(),
        );
        log!("getting {version}");
        std::thread::spawn(move || {
            let r = fetch::ensure(&version, &local, bucket.as_deref(), &*releases, &policy)
                .map(|got| got.signed)
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Event::Fetched(version, r));
        });
    }

    fn run_one(&mut self, version: &str, dir: &Path) -> Outcome {
        let child = match self.spawn(version, dir) {
            Ok(c) => c,
            Err(e) => return Outcome::Failed(format!("{e:#}"), Vec::new()),
        };
        let trial = self.st.trial && self.st.current.as_deref() == Some(version);
        let mut run = Run::new(Instant::now());
        let mut confirmed = !trial;
        let mut next_probe = Instant::now();
        let mut next_confirm = Instant::now();
        let mut switch_at: Option<Instant> = None;
        loop {
            match self.next(TICK) {
                Got::Term => {
                    self.stop(&child);
                    return Outcome::Stopped;
                }
                Got::Exit(pid, status) if pid == child.pid => {
                    unsafe { libc::kill(-child.pid, libc::SIGKILL) };
                    let how = describe(status);
                    log!("hub {version} {how}");
                    if libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == NEWER_DATABASE {
                        return Outcome::Refused(lines(&child.tail));
                    }
                    let up_for = run.up.map(|u| u.elapsed()).unwrap_or_default();
                    if !confirmed {
                        return Outcome::Failed(
                            run.exited(Instant::now(), &how),
                            lines(&child.tail),
                        );
                    }
                    return Outcome::Exited(up_for);
                }
                Got::Exit(..) | Got::Nothing => {}
                Got::Event(Event::Ask(Ask::Status, reply)) => {
                    let _ = reply.send(self.status(Some(version)));
                }
                Got::Event(Event::Ask(Ask::Switch { version: to }, reply)) => {
                    if switch_at.is_some() {
                        let _ = reply.send(json!({ "error": "the hub is already switching" }));
                    } else {
                        self.ask_switch(to, version, reply);
                    }
                }
                Got::Event(Event::Fetched(v, r)) => {
                    let to = v.clone();
                    if self.fetched(v, r, true) {
                        log!("switching from {version} to {to}");
                        switch_at = Some(Instant::now() + Duration::from_secs(1));
                    }
                }
            }
            let now = Instant::now();
            if let Some(f) = self.fetching.as_mut() {
                f.overdue(now);
            }
            if switch_at.is_some_and(|at| now >= at) {
                self.stop(&child);
                return if self.term {
                    Outcome::Stopped
                } else {
                    Outcome::Switched
                };
            }
            if run.up.is_none() && now >= next_probe {
                next_probe = now + Duration::from_secs(1);
                match probe(self.cfg.probe) {
                    Some(h) if h.version.as_deref() == Some(version) => {
                        run.up = Some(now);
                        log!("hub {version} is up");
                        if let Some(schema) = h.schema {
                            self.saw_schema(version, schema);
                        }
                    }
                    Some(h) => run.answered_as = Some(h.version.unwrap_or_default()),
                    None => {}
                }
            }
            if !confirmed && switch_at.is_none() {
                match run.judge(now) {
                    Verdict::Wait => {}
                    Verdict::Good if now >= next_confirm => match self.confirm(version) {
                        Ok(()) => confirmed = true,
                        Err(e) => {
                            log!("couldn't record that {version} is good: {e:#}");
                            next_confirm = now + Duration::from_secs(5);
                        }
                    },
                    Verdict::Good => {}
                    Verdict::Bad(why) => {
                        log!("hub {version} is no good: {why}");
                        let lines = lines(&child.tail);
                        self.stop(&child);
                        return Outcome::Failed(why, lines);
                    }
                }
            }
        }
    }

    fn run(&mut self) -> i32 {
        let mut quick = 0u32;
        loop {
            let state = self.state.clone();
            let s = state.clone();
            let Some(st) = self.retry("read the launcher's state", move || Ok(store::load(&*s)?.0))
            else {
                return 0;
            };
            self.st = st;
            let version = match self.st.current.clone() {
                Some(v) => v,
                None => {
                    let releases = self.releases.clone();
                    let Some(newest) =
                        self.retry("find the newest release", move || releases.newest())
                    else {
                        return 0;
                    };
                    log!("no version recorded yet, so it starts with the newest, {newest}");
                    let s = state.clone();
                    let Some((st, _)) = self.retry("record the version", move || {
                        store::update(&*s, |st| st.start_with(&newest))
                    }) else {
                        return 0;
                    };
                    self.st = st;
                    match self.st.current.clone() {
                        Some(v) => v,
                        None => continue,
                    }
                }
            };
            let trial = self.st.trial;
            let (v, local, bucket, releases, policy) = (
                version.clone(),
                self.cfg.local.clone(),
                self.bucket.clone(),
                self.releases.clone(),
                self.verify_policy(),
            );
            let Some(got) = self.wait_for(move || {
                fetch::ensure(&v, &local, bucket.as_deref(), &*releases, &policy)
            }) else {
                return 0;
            };
            let outcome = match got {
                Ok(ensured) => {
                    if ensured.signed && !self.st.signed_only {
                        let s = state.clone();
                        if let Some((st, _)) =
                            self.retry("record signed release enforcement", move || {
                                store::update(&*s, |st| {
                                    st.mark_signed();
                                })
                            })
                        {
                            self.st = st;
                        }
                    }
                    log!(
                        "hub {version} is from {}",
                        match ensured.from {
                            fetch::From::Disk => "the data folder",
                            fetch::From::Bucket => "the bucket",
                            fetch::From::Release => "its release",
                        }
                    );
                    self.run_one(&version, &ensured.dir)
                }
                Err(e) => Outcome::Failed(format!("couldn't get it: {e:#}"), Vec::new()),
            };
            match outcome {
                Outcome::Stopped => return 0,
                Outcome::Switched => quick = 0,
                Outcome::Refused(lines) => {
                    log!("hub {version} won't open the database: {TOO_OLD}");
                    let (s, v) = (state.clone(), version.clone());
                    let r = self.retry("record that it was refused", move || {
                        store::update(&*s, |st| {
                            st.refused(&v, TOO_OLD.into(), lines.clone(), now_ms())
                        })
                    });
                    match r {
                        None => return 0,
                        Some((st, true)) => {
                            log!("going back to {}", st.current.as_deref().unwrap_or("?"));
                        }
                        Some(_) => {
                            if !self.pause(backoff(quick)) {
                                return 0;
                            }
                            quick += 1;
                        }
                    }
                }
                Outcome::Failed(why, lines) if trial => {
                    log!("{version} failed its first start: {why}");
                    let (s, v) = (state.clone(), version.clone());
                    let r = self.retry("record the failure", move || {
                        store::update(&*s, |st| st.fail(&v, why.clone(), lines.clone(), now_ms()))
                    });
                    match r {
                        None => return 0,
                        Some((st, _)) if st.current.as_deref() != Some(version.as_str()) => {
                            log!("going back to {}", st.current.as_deref().unwrap_or("?"));
                        }
                        Some(_) => {
                            if !self.pause(backoff(quick)) {
                                return 0;
                            }
                            quick += 1;
                        }
                    }
                }
                Outcome::Failed(why, _) => {
                    log!("hub {version}: {why}");
                    if !self.pause(backoff(quick)) {
                        return 0;
                    }
                    quick += 1;
                }
                Outcome::Exited(up_for) => {
                    if up_for > Duration::from_secs(300) {
                        quick = 0;
                    }
                    if !self.pause(backoff(quick)) {
                        return 0;
                    }
                    quick += 1;
                }
            }
        }
    }
}

fn run_cli(args: &[String]) -> Result<bool> {
    let Some(sub) = args.get(1).map(String::as_str) else {
        return Ok(false);
    };
    match sub {
        "release-keygen" => {
            let keys = corra_sign::generate()?;
            println!("CORRA_RELEASE_KEY_MLDSA87={}", keys.mldsa87_pkcs8_b64);
            println!("CORRA_RELEASE_KEY_P384={}", keys.p384_pkcs8_b64);
            println!("CORRA_RELEASE_PUBKEY='{}'", keys.public_json);
            Ok(true)
        }
        "release-sign" => {
            let path = args.get(2).map(PathBuf::from).ok_or_else(|| {
                anyhow::anyhow!("usage: corra-launcher release-sign <SHA256SUMS>")
            })?;
            let pq = env("CORRA_RELEASE_KEY_MLDSA87")
                .ok_or_else(|| anyhow::anyhow!("CORRA_RELEASE_KEY_MLDSA87 is not set"))?;
            let ec = env("CORRA_RELEASE_KEY_P384")
                .ok_or_else(|| anyhow::anyhow!("CORRA_RELEASE_KEY_P384 is not set"))?;
            let sums =
                std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            let sig = corra_sign::sign(&sums, &pq, &ec)?;
            let sig_path = PathBuf::from(format!("{}.sig", path.display()));
            std::fs::write(&sig_path, &sig)
                .with_context(|| format!("writing {}", sig_path.display()))?;
            Ok(true)
        }
        "release-verify" => {
            let path = args.get(2).map(PathBuf::from).ok_or_else(|| {
                anyhow::anyhow!(
                    "usage: corra-launcher release-verify <SHA256SUMS> [SHA256SUMS.sig]"
                )
            })?;
            let sig_path = args
                .get(3)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(format!("{}.sig", path.display())));
            let keys = corra_sign::release_public_keys()?
                .ok_or_else(|| anyhow::anyhow!("no release public key is configured"))?;
            let sums =
                std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            let sig = std::fs::read(&sig_path)
                .with_context(|| format!("reading {}", sig_path.display()))?;
            corra_sign::verify(&keys, &sums, &sig)?;
            println!("ok");
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn main() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let args: Vec<String> = std::env::args().collect();
    match run_cli(&args) {
        Ok(true) => return,
        Ok(false) => {}
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::exit(1);
        }
    }
    let sigs = block_signals();
    unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) };
    let keys = match corra_sign::release_public_keys() {
        Ok(k) => k,
        Err(e) => {
            log!("{e:#}");
            std::process::exit(2);
        }
    };
    let require_signed = corra_sign::require_signed_env();
    let cfg = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            log!("{e:#}");
            std::process::exit(2);
        }
    };
    let (tx, rx) = std::sync::mpsc::channel();
    if let Err(e) = control::serve(&cfg.socket, tx.clone()) {
        log!("{e:#}");
        std::process::exit(2);
    }
    let bucket: Option<Arc<dyn Blobs>> = match cfg.bucket.as_ref().map(S3::new).transpose() {
        Ok(b) => b.map(|b| Arc::new(b) as Arc<dyn Blobs>),
        Err(e) => {
            log!("{e:#}");
            std::process::exit(2);
        }
    };
    let state = bucket
        .clone()
        .unwrap_or_else(|| Arc::new(Disk::new(&cfg.local)) as Arc<dyn Blobs>);
    log!(
        "starting; its state is in {}, releases come from {}",
        if bucket.is_some() {
            "the bucket"
        } else {
            "the data folder"
        },
        cfg.releases
    );
    let mut l = Launcher {
        releases: Arc::new(Http::new(&cfg.releases)),
        cfg,
        sigs,
        rx,
        tx,
        bucket,
        state,
        st: State::default(),
        keys,
        require_signed,
        term: false,
        exits: VecDeque::new(),
        fetching: None,
    };
    let code = l.run();
    let _ = std::fs::remove_file(&l.cfg.socket);
    log!("stopped");
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_answers_are_read_for_the_version() {
        let ok = "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\nX-Corra-Version: 2026.11.26-1432-6793d3e\r\nx-corra-schema: 13\r\n\r\nok";
        assert_eq!(
            parse_health(ok),
            Some(Health {
                version: Some("2026.11.26-1432-6793d3e".into()),
                schema: Some(13)
            })
        );
        assert_eq!(
            parse_health("HTTP/1.1 200 OK\r\n\r\nok"),
            Some(Health {
                version: None,
                schema: None
            })
        );
        assert_eq!(
            parse_health("HTTP/1.1 503 Service Unavailable\r\n\r\n"),
            None
        );
        assert_eq!(parse_health(""), None);
    }

    #[test]
    fn log_lines_lose_their_colours() {
        assert_eq!(
            strip_ansi("\x1b[2m2026\x1b[0m \x1b[31mERROR\x1b[0m boom"),
            "2026 ERROR boom"
        );
    }

    #[test]
    fn the_hub_gets_signals_the_launcher_blocks() {
        block_signals();
        let out = hub_command(Path::new("/usr/bin/grep"))
            .args(["SigBlk", "/proc/self/status"])
            .output()
            .unwrap();
        let line = String::from_utf8(out.stdout).unwrap();
        assert_eq!(
            line.split_whitespace().nth(1),
            Some("0000000000000000"),
            "{line}"
        );
    }

    fn launcher(
        dir: &Path,
        bucket: Option<Arc<dyn Blobs>>,
        releases: Arc<dyn Releases>,
    ) -> Launcher {
        let (tx, rx) = std::sync::mpsc::channel();
        let local = dir.join("data/launcher");
        Launcher {
            cfg: Config {
                data: dir.join("data"),
                local: local.clone(),
                releases: String::new(),
                bucket: None,
                probe: "127.0.0.1:1".parse().unwrap(),
                socket: dir.join("sock"),
                litestream: None,
            },
            sigs: unsafe { std::mem::zeroed() },
            rx,
            tx,
            releases,
            bucket,
            state: Arc::new(Disk::new(&local)),
            st: State::default(),
            keys: None,
            require_signed: false,
            term: false,
            exits: VecDeque::new(),
            fetching: None,
        }
    }

    fn set(l: &mut Launcher, f: impl Fn(&mut State)) {
        l.st = store::update(&*l.state, f).unwrap().0;
    }

    fn fetched(l: &mut Launcher) -> bool {
        match l.rx.recv_timeout(Duration::from_secs(20)).unwrap() {
            Event::Fetched(v, r) => l.fetched(v, r, true),
            Event::Ask(..) => panic!("expected a fetch"),
        }
    }

    #[test]
    fn a_version_downloading_while_another_is_kept_survives_the_prune() {
        let t = tempfile::tempdir().unwrap();
        let releases = Arc::new(fetch::testing::Fake::new(&t.path().join("rel")));
        let (reached_tx, reached) = std::sync::mpsc::channel();
        let (open, open_rx) = std::sync::mpsc::channel();
        let gate = fetch::testing::Gate {
            inner: Disk::new(&t.path().join("bucket")),
            at: "releases/c/corra-runner".into(),
            reached: Mutex::new(Some(reached_tx)),
            open: Mutex::new(Some(open_rx)),
        };
        let mut l = launcher(t.path(), Some(Arc::new(gate)), releases.clone());
        for v in ["z", "a", "b", "c"] {
            releases.publish(v, None);
        }
        for v in ["z", "a", "b"] {
            fetch::ensure(
                v,
                &l.cfg.local,
                l.bucket.as_deref(),
                &*releases,
                &fetch::VerifyPolicy::None,
            )
            .unwrap();
        }
        set(&mut l, |s| {
            s.start_with("a");
            s.confirm("a");
            s.switch("b");
        });
        let (reply, answer) = std::sync::mpsc::channel();
        l.ask_switch("c".into(), "b", reply);
        reached.recv_timeout(Duration::from_secs(20)).unwrap();
        l.confirm("b").unwrap();
        open.send(()).unwrap();
        assert!(fetched(&mut l));
        assert_eq!(
            answer.recv_timeout(Duration::from_secs(5)).unwrap(),
            json!({ "ok": true })
        );
        assert_eq!(l.st.current.as_deref(), Some("c"));
        let bucket = Disk::new(&t.path().join("bucket"));
        for name in fetch::FILES.iter().chain([fetch::SUMS].iter()) {
            assert!(
                bucket.get(&format!("releases/c/{name}")).unwrap().is_some(),
                "{name}"
            );
        }
        assert!(bucket.get("releases/z/corra-hub").unwrap().is_none());
        assert!(bucket.get("releases/a/corra-hub").unwrap().is_some());
        let got = fetch::ensure(
            "c",
            &l.cfg.local,
            None,
            &*releases,
            &fetch::VerifyPolicy::None,
        )
        .unwrap();
        assert_eq!(got.from, fetch::From::Disk);
    }

    #[test]
    fn switching_to_a_signed_release_latches_signed_only_and_refuses_unsigned_downgrade() {
        let t = tempfile::tempdir().unwrap();
        let keys = corra_sign::generate().unwrap();
        let releases = Arc::new(fetch::testing::Fake::new(&t.path().join("rel")));
        releases.publish("v1", None);
        releases.publish_signed(
            "v2",
            None,
            Some((&keys.mldsa87_pkcs8_b64, &keys.p384_pkcs8_b64)),
        );
        let mut l = launcher(t.path(), None, releases);
        l.keys = Some(keys.public.clone());
        set(&mut l, |s| {
            s.start_with("v1");
            s.confirm("v1");
        });
        assert!(!l.st.signed_only);

        let (reply, answer) = std::sync::mpsc::channel();
        l.ask_switch("v2".into(), "v1", reply);
        assert!(fetched(&mut l));
        assert_eq!(
            answer.recv_timeout(Duration::from_secs(5)).unwrap(),
            json!({ "ok": true })
        );
        assert!(l.st.signed_only);
        assert!(store::load(&*l.state).unwrap().0.signed_only);

        let (reply, answer) = std::sync::mpsc::channel();
        l.ask_switch("v1".into(), "v2", reply);
        assert!(!fetched(&mut l));
        let told = answer.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            told["error"]
                .as_str()
                .unwrap()
                .contains("missing SHA256SUMS.sig"),
            "{told}"
        );
    }

    #[test]
    fn a_download_past_its_deadline_doesnt_switch() {
        let t = tempfile::tempdir().unwrap();
        let releases = Arc::new(fetch::testing::Fake::new(&t.path().join("rel")));
        releases.publish("b", None);
        let mut l = launcher(t.path(), None, releases);
        set(&mut l, |s| {
            s.start_with("a");
            s.confirm("a");
        });
        let (reply, answer) = std::sync::mpsc::channel();
        l.ask_switch("b".into(), "a", reply);
        l.fetching
            .as_mut()
            .unwrap()
            .overdue(Instant::now() + FETCH_WITHIN);
        let told = answer.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            told["error"].as_str().unwrap().contains("didn't switch"),
            "{told}"
        );
        assert!(!fetched(&mut l));
        assert!(l.fetching.is_none());
        assert_eq!(
            store::load(&*l.state).unwrap().0.current.as_deref(),
            Some("a")
        );
    }

    #[test]
    fn a_rollback_across_a_schema_change_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let releases = Arc::new(fetch::testing::Fake::new(&t.path().join("rel")));
        let mut l = launcher(t.path(), None, releases.clone());
        set(&mut l, |s| {
            s.start_with("a");
            s.saw_schema("a", 13);
            s.confirm("a");
            s.switch("b");
            s.saw_schema("b", 14);
            s.confirm("b");
        });
        let (reply, answer) = std::sync::mpsc::channel();
        l.ask_switch("a".into(), "b", reply);
        let told = answer.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            told["error"]
                .as_str()
                .unwrap()
                .contains("can't roll back to a"),
            "{told}"
        );
        assert!(l.fetching.is_none());
        assert!(releases.calls().is_empty());
    }

    #[test]
    fn the_last_40_log_lines_are_kept() {
        let tail: Tail = Arc::new(Mutex::new(VecDeque::new()));
        let text: String = (0..50)
            .map(|i| format!("\x1b[2mline {i}\x1b[0m\n"))
            .collect();
        tee(std::io::Cursor::new(text), std::io::sink(), tail.clone());
        let until = Instant::now() + Duration::from_secs(10);
        while lines(&tail).last().map(String::as_str) != Some("line 49") {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        let got = lines(&tail);
        assert_eq!((got.len(), got[0].as_str()), (TAIL, "line 10"));
    }

    #[test]
    fn backoff_grows_to_a_minute() {
        assert_eq!(backoff(0), Duration::from_secs(2));
        assert_eq!(backoff(3), Duration::from_secs(16));
        assert_eq!(backoff(20), Duration::from_secs(60));
    }

    #[test]
    fn tls_prefers_hybrid_post_quantum_key_exchange() {
        let _ = http_agent();
        let provider = rustls::crypto::CryptoProvider::get_default()
            .expect("http_agent installs the default crypto provider");
        assert_eq!(
            provider.kx_groups.first().map(|g| g.name()),
            Some(rustls::NamedGroup::X25519MLKEM768)
        );
    }
}
