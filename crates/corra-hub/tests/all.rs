use std::ffi::{OsStr, OsString};
use std::sync::OnceLock;

use tokio::sync::{Mutex, MutexGuard};

pub(crate) struct EnvGuard {
    _lock: MutexGuard<'static, ()>,
    saved: Vec<(String, Option<OsString>)>,
}

impl EnvGuard {
    pub(crate) async fn lock() -> Self {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        Self {
            _lock: LOCK.get_or_init(|| Mutex::new(())).lock().await,
            saved: Vec::new(),
        }
    }

    pub(crate) fn set(&mut self, key: &str, val: impl AsRef<OsStr>) {
        if !self.saved.iter().any(|(k, _)| k == key) {
            self.saved.push((key.to_string(), std::env::var_os(key)));
        }
        unsafe { std::env::set_var(key, val) };
    }

    pub(crate) fn remove(&mut self, key: &str) {
        if !self.saved.iter().any(|(k, _)| k == key) {
            self.saved.push((key.to_string(), std::env::var_os(key)));
        }
        unsafe { std::env::remove_var(key) };
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, prev) in self.saved.iter().rev() {
            match prev {
                Some(v) => unsafe { std::env::set_var(key, v) },
                None => unsafe { std::env::remove_var(key) },
            }
        }
    }
}

pub(crate) async fn until<F, Fut>(hub: &corra_hub::hub::HubRef, what: &str, mut ready: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    use tokio::sync::broadcast::error::RecvError;
    let mut news = hub.subscribe();
    let waited = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !ready().await {
            match news.recv().await {
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return false,
            }
        }
        true
    })
    .await;
    assert_eq!(waited, Ok(true), "{what} never happened");
}

pub(crate) async fn all_quiet() {
    tokio::time::pause();
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    tokio::time::resume();
}

pub(crate) type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn heard_until_pong(ws: &mut Ws) -> Vec<String> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    ws.send(Message::Ping("so far".into())).await.unwrap();
    let mut heard = vec![];
    let answered = async {
        while let Some(m) = ws.next().await {
            match m.unwrap() {
                Message::Text(t) => heard.push(t.to_string()),
                Message::Pong(_) => return true,
                Message::Ping(_) | Message::Binary(_) | Message::Close(_) | Message::Frame(_) => {}
            }
        }
        false
    };
    let answered = tokio::time::timeout(std::time::Duration::from_secs(5), answered).await;
    assert_eq!(answered, Ok(true), "the hub never answered a ping");
    heard
}

pub(crate) async fn heard_once_quiet(ws: &mut Ws) -> Vec<String> {
    let mut heard = heard_until_pong(ws).await;
    all_quiet().await;
    heard.extend(heard_until_pong(ws).await);
    heard
}

pub(crate) fn db_file(data: &std::path::Path) -> rusqlite::Connection {
    let c = rusqlite::Connection::open(data.join("corra.db")).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    c
}

pub(crate) fn seed_default_branch(data: &std::path::Path, repo: &str, branch: &str) {
    db_file(data)
        .execute(
            "INSERT INTO default_branches (repo, branch, at) VALUES (?1, ?2, ?3)",
            rusqlite::params![repo, branch, corra_proto::now_ms()],
        )
        .unwrap();
}

pub(crate) fn icon_png(rgba: [u8; 4]) -> Vec<u8> {
    use std::io::Write as _;
    fn crc32(parts: &[&[u8]]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for bytes in parts {
            for &b in *bytes {
                crc ^= b as u32;
                for _ in 0..8 {
                    crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
                }
            }
        }
        !crc
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&crc32(&[kind, data]).to_be_bytes());
    }
    let mut raw = Vec::with_capacity(128 * (1 + 128 * 4));
    for y in 0..128i32 {
        raw.push(0);
        for x in 0..128i32 {
            if (x - 64).abs() < 36 && (y - 64).abs() < 36 {
                raw.extend_from_slice(&rgba);
            } else {
                raw.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&raw).unwrap();
    let idat = encoder.finish().unwrap();
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&128u32.to_be_bytes());
    ihdr.extend_from_slice(&128u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &idat);
    chunk(&mut out, b"IEND", b"");
    out
}

mod all {
    mod access;
    mod access_edges;
    mod access_walls;
    mod agent37;
    mod antigravity;
    mod approvals;
    mod away;
    mod blobs;
    mod bucket;
    mod call_order;
    mod change_log;
    mod chatgpt;
    mod choices;
    mod computers;
    mod copy_schema;
    mod copy_sync;
    mod deliveries;
    mod devices;
    mod dictation;
    mod doing;
    mod downloads;
    mod env;
    mod exa;
    mod find;
    mod follow;
    mod fresh_machines;
    mod github_signin;
    mod github_tools;
    mod guarded_pushes;
    mod history;
    mod icons;
    mod import;
    mod kinds;
    mod lease;
    mod local_sync;
    mod locking;
    mod machine_lifecycle;
    mod media;
    mod merge;
    mod outages;
    mod outdated;
    mod permissions;
    mod phone;
    mod phone_panel;
    mod private_files;
    mod projects;
    mod push;
    mod queue;
    mod reminders;
    mod rentals;
    mod restart;
    mod retention;
    mod runtime_context;
    mod sail;
    pub(crate) mod sandboxes;
    mod schema;
    mod schema_fixture;
    mod search;
    mod secret;
    mod security;
    mod seen;
    mod servers;
    mod session_files;
    mod settle;
    mod setup;
    mod shared_agents;
    mod signin;
    mod sleep;
    mod speed_budget;
    mod spend;
    mod started;
    mod status;
    mod strays;
    mod switch;
    mod themes;
    mod titles;
    mod tools_scope;
    mod update;
    mod uploads;
    mod usage;
    pub(crate) mod wake;
    mod window;
}

pub(crate) async fn sign_in_to_github(hub: &corra_hub::hub::Hub, token: &str) {
    let tokens = corra_hub::github_auth::Tokens {
        access_token: token.into(),
        expires_at: None,
        refresh_token: None,
        refresh_expires_at: None,
        login: "octocat".into(),
        needs_sign_in: false,
    };
    hub.secrets()
        .set(
            corra_hub::keys::GITHUB_SIGN_IN,
            &serde_json::to_string(&tokens).unwrap(),
        )
        .await
        .unwrap();
}

pub(crate) async fn run_turn(
    hub: &corra_hub::hub::Hub,
    thread: corra_proto::ThreadId,
    message: &str,
    input: &[corra_proto::InputPart],
) {
    use corra_proto::{AgentSettings, Event, TurnOutcome, now_ms};
    for event in [
        Event::TurnStarted {
            turn: message.into(),
            input: input.to_vec(),
            settings: AgentSettings::default(),
            cause: None,
        },
        Event::TurnCompleted {
            turn: message.into(),
            outcome: TurnOutcome::Completed,
            usage: None,
            error: None,
            anchor: None,
            resets_at: None,
            summary: None,
            session_lost: false,
        },
    ] {
        hub.append(thread, None, now_ms(), event).await.unwrap();
    }
}
