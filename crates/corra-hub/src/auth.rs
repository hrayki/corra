use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use axum::Json;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::{Extensions, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use corra_proto::now_ms;
use corra_proto::reply::{DeviceForm, SignInMethod, SignedIn};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::json;

use crate::hub::{HubRef, Outbound, hash_token, new_token};
use corra_core::Readable;

const COOKIE: &str = "corra_session";
const SESSION_DAYS: i64 = 365;
const WRONG_TRIES: u32 = 10;
const WRONG_WINDOW: Duration = Duration::from_secs(60);

pub struct Auth {
    secure_cookie: bool,
    pub dev_no_auth: bool,
    key_hash: Mutex<Option<String>>,
    trust_ip_header: Option<String>,
    failures: Mutex<HashMap<String, (Instant, u32)>>,
    pairing: Mutex<HashMap<String, Instant>>,
}

pub type AuthRef = Arc<Auth>;

impl Auth {
    pub fn new(public_url: &str, dev_no_auth: bool) -> AuthRef {
        Arc::new(Auth {
            secure_cookie: public_url.starts_with("https://"),
            dev_no_auth,
            key_hash: Mutex::new(None),
            trust_ip_header: std::env::var("CORRA_TRUST_IP_HEADER")
                .ok()
                .map(|h| h.trim().to_ascii_lowercase())
                .filter(|h| !h.is_empty()),
            failures: Mutex::new(HashMap::new()),
            pairing: Mutex::new(HashMap::new()),
        })
    }
}

impl Auth {
    pub(crate) fn client(&self, headers: &HeaderMap, ext: &Extensions) -> String {
        let named = self
            .trust_ip_header
            .as_deref()
            .and_then(|h| headers.get(h))
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').map(str::trim).find(|p| !p.is_empty()));
        if let Some(ip) = named {
            return ip.to_string();
        }
        ext.get::<ConnectInfo<std::net::SocketAddr>>()
            .map(|c| c.0.ip().to_string())
            .unwrap_or_default()
    }

    pub(crate) fn locked_out(&self, client: &str) -> bool {
        let mut f = self.failures.lock().unwrap();
        f.retain(|_, (since, _)| since.elapsed() < WRONG_WINDOW);
        f.get(client).is_some_and(|(_, n)| *n >= WRONG_TRIES)
    }

    pub(crate) fn failed(&self, client: &str) {
        let mut f = self.failures.lock().unwrap();
        let e = f.entry(client.to_string()).or_insert((Instant::now(), 0));
        e.1 += 1;
    }
}

fn too_many() -> Response {
    err(
        StatusCode::TOO_MANY_REQUESTS,
        "Too many wrong tries from here; try again in a minute.",
    )
}

fn err(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

pub async fn load_access_key(hub: &HubRef, auth: &Auth, data: &std::path::Path) -> Result<()> {
    let from_env = std::env::var("CORRA_ACCESS_KEY")
        .ok()
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty());
    let key = match from_env {
        Some(k) => {
            if k.len() < 16 {
                anyhow::bail!("CORRA_ACCESS_KEY must be at least 16 characters");
            }
            k
        }
        None => {
            let path = data.join("access-key");
            match std::fs::read_to_string(&path) {
                Ok(k) if !k.trim().is_empty() => k.trim().to_string(),
                _ => {
                    use std::io::Write;
                    use std::os::unix::fs::OpenOptionsExt;
                    let k = new_token("key");
                    let mut f = std::fs::OpenOptions::new()
                        .write(true)
                        .create(true)
                        .truncate(true)
                        .mode(0o600)
                        .open(&path)?;
                    f.write_all(k.as_bytes())?;
                    tracing::warn!(
                        "no CORRA_ACCESS_KEY: sign in with the key in {}",
                        path.display()
                    );
                    k
                }
            }
        }
    };
    let hash = hash_token(&key);
    let known: Option<String> = hub
        .db()
        .read(move |c| c.query_row("SELECT access_key FROM hub", [], |r| r.get(0)))
        .await?;
    if known.as_deref() != Some(hash.as_str()) {
        let saved = hash.clone();
        hub.db()
            .write(move |c| {
                c.execute("DELETE FROM sessions", [])?;
                c.execute("UPDATE hub SET access_key = ?1", [&saved])
            })
            .await?;
        tracing::info!("the access key is new, so every earlier sign-in was signed out");
    }
    *auth.key_hash.lock().unwrap() = Some(hash);
    Ok(())
}

#[derive(Clone)]
struct Session {
    id: String,
    kind: String,
    method: String,
    name: String,
    browser: Option<String>,
    os: Option<String>,
    form: Option<String>,
    created_at: i64,
    used_at: Option<i64>,
    expires_at: i64,
}

fn row_session(r: &rusqlite::Row) -> rusqlite::Result<Session> {
    Ok(Session {
        id: r.get(0)?,
        kind: r.get(1)?,
        method: r.get(2)?,
        name: r.get(3)?,
        browser: r.get(4)?,
        os: r.get(5)?,
        form: r.get(6)?,
        created_at: r.get(7)?,
        used_at: r.get(8)?,
        expires_at: r.get(9)?,
    })
}

pub async fn session_valid(hub: &HubRef, token: &str) -> bool {
    let id = hash_token(token);
    hub.db()
        .read(move |c| {
            c.query_row(
                "SELECT expires_at > ?2 FROM sessions WHERE id = ?1",
                params![id, now_ms()],
                |r| r.get(0),
            )
            .optional()
        })
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
}

pub async fn list_sessions(hub: &HubRef, current: Option<&str>) -> Result<Vec<SignedIn>> {
    let now = now_ms();
    let sessions: Vec<Session> = hub.db().write(move |c| {
        c.execute("DELETE FROM sessions WHERE expires_at <= ?1", [now])?;
        c.prepare("SELECT id, kind, method, name, browser, os, form, created_at, used_at, expires_at FROM sessions")?
            .query_map([], row_session)?
            .readable("the sign-ins")
    }).await?;
    let pushed = crate::notify::subscribed_sessions(hub.db()).await?;
    let mut out: Vec<SignedIn> = sessions
        .iter()
        .map(|s| {
            let d = describe_session(s);
            SignedIn {
                id: s.id.clone(),
                current: current == Some(s.id.as_str()),
                push: pushed.contains(&s.id),
                method: d.method,
                title: d.title,
                form: d.form,
                created: s.created_at,
                used: s.used_at,
                expires: s.expires_at,
            }
        })
        .collect();
    out.sort_by_key(|v| (!v.current, -v.created));
    Ok(out)
}

pub async fn session_exists(hub: &HubRef, id: &str) -> bool {
    let id = id.to_owned();
    hub.db()
        .read(move |c| {
            c.query_row("SELECT 1 FROM sessions WHERE id = ?1", [id], |_| Ok(()))
                .optional()
        })
        .await
        .is_ok_and(|found| found.is_some())
}

pub fn touch_session(hub: &HubRef, id: &str) {
    let id = id.to_owned();
    let db = hub.db().clone();
    tokio::spawn(async move {
        let now = now_ms();
        if let Err(e) = db
            .write(move |c| {
                c.execute(
                    "UPDATE sessions SET used_at = ?2 WHERE id = ?1",
                    params![id, now],
                )
            })
            .await
        {
            tracing::warn!("couldn't note a sign-in's last use: {e:#}");
        }
    });
}

async fn end_session(hub: &HubRef, id: &str) -> Result<()> {
    let id = id.to_owned();
    hub.db()
        .write({
            let id = id.clone();
            move |c| c.execute("DELETE FROM sessions WHERE id = ?1", [id])
        })
        .await?;
    hub.publish(Outbound::SignedOut(id));
    Ok(())
}

pub async fn revoke_session(hub: &HubRef, id: &str) -> Result<()> {
    if id.len() != 64 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        anyhow::bail!("no such session");
    }
    end_session(hub, id).await
}

async fn insert_session(db: &crate::db::Db, s: &Session) -> Result<()> {
    let s = s.to_owned();
    db.write(move |c| {
        c.execute(
            "INSERT INTO sessions (id, kind, method, name, browser, os, form, created_at, used_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                s.id, s.kind, s.method, s.name, s.browser, s.os, s.form, s.created_at, s.used_at,
                s.expires_at
            ],
        )
        .map(|_| ())
    }).await
}

pub async fn create_device_session(db: &crate::db::Db, name: &str) -> Result<String> {
    let token = new_token("cs");
    insert_session(
        db,
        &Session {
            id: hash_token(&token),
            kind: "device".into(),
            method: "cli".into(),
            name: name.to_string(),
            browser: None,
            os: None,
            form: None,
            created_at: now_ms(),
            used_at: None,
            expires_at: now_ms() + SESSION_DAYS * 86_400_000,
        },
    )
    .await?;
    Ok(token)
}

async fn create_session(
    hub: &HubRef,
    kind: &str,
    method: &str,
    name: &str,
    ua: Option<&str>,
) -> Result<String> {
    let name: String = name
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect();
    let device = ua.map(crate::ua::parse_ua).unwrap_or_default();
    let token = new_token("cs");
    insert_session(
        hub.db(),
        &Session {
            id: hash_token(&token),
            kind: kind.to_string(),
            method: method.to_string(),
            name,
            browser: device.browser.map(String::from),
            os: device.os.map(String::from),
            form: device.form.map(String::from),
            created_at: now_ms(),
            used_at: None,
            expires_at: now_ms() + SESSION_DAYS * 86_400_000,
        },
    )
    .await?;
    Ok(token)
}

struct SessionLook {
    method: SignInMethod,
    title: String,
    form: Option<DeviceForm>,
}

fn describe_session(s: &Session) -> SessionLook {
    let text = |v: &Option<String>| v.clone().filter(|x| !x.is_empty());
    let method = match s.method.as_str() {
        "key" => SignInMethod::Key,
        "pair" => SignInMethod::Pair,
        _ => SignInMethod::Cli,
    };
    let (browser, os) = (text(&s.browser), text(&s.os));
    let name = Some(s.name.clone()).filter(|n| !n.is_empty());
    let title = match (name, &browser, &os) {
        (Some(name), ..) if s.kind == "device" => name,
        (_, Some(b), Some(o)) => format!("{b} on {o}"),
        (_, None, Some(o)) => o.clone(),
        (_, Some(b), None) => b.clone(),
        (_, None, None) if method == SignInMethod::Key => "A browser".into(),
        (_, None, None) => "A device".into(),
    };
    let form = match s.form.as_deref() {
        Some("phone") => Some(DeviceForm::Phone),
        Some("tablet") => Some(DeviceForm::Tablet),
        Some("desktop") => Some(DeviceForm::Desktop),
        _ => None,
    };
    SessionLook {
        method,
        title,
        form,
    }
}

fn session_cookie(auth: &Auth, token: String) -> Cookie<'static> {
    Cookie::build((COOKIE, token))
        .http_only(true)
        .secure(auth.secure_cookie)
        .same_site(SameSite::Strict)
        .path("/")
        .max_age(time::Duration::days(SESSION_DAYS))
        .build()
}

pub async fn request_authorized(
    hub: &HubRef,
    auth: &Auth,
    jar: &CookieJar,
    headers: &HeaderMap,
    query_token: Option<&str>,
) -> bool {
    request_session(hub, auth, jar, headers, query_token)
        .await
        .is_some()
}

pub async fn request_session(
    hub: &HubRef,
    auth: &Auth,
    jar: &CookieJar,
    headers: &HeaderMap,
    query_token: Option<&str>,
) -> Option<String> {
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let mut found = None;
    for t in [jar.get(COOKIE).map(|c| c.value()), bearer, query_token]
        .into_iter()
        .flatten()
    {
        if session_valid(hub, t).await {
            found = Some(hash_token(t));
            break;
        }
    }
    match found {
        Some(s) => Some(s),
        None if auth.dev_no_auth => Some("dev".into()),
        None => None,
    }
}

#[derive(Clone)]
pub struct AppState {
    pub hub: HubRef,
    pub auth: AuthRef,
    pub data: std::path::PathBuf,
    pub themes: Arc<crate::themes::Shelf>,
}

pub async fn state(State(s): State<AppState>, jar: CookieJar, headers: HeaderMap) -> Response {
    Json(json!({
        "signed_in": request_authorized(&s.hub, &s.auth, &jar, &headers, None).await,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct KeyLogin {
    key: String,
    #[serde(default)]
    device: Option<String>,
}

pub async fn key_login(
    State(s): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    ext: Extensions,
    Json(body): Json<KeyLogin>,
) -> Response {
    let client = s.auth.client(&headers, &ext);
    if s.auth.locked_out(&client) {
        return too_many();
    }
    let expected = s.auth.key_hash.lock().unwrap().clone();
    if expected.is_none() || expected.as_deref() != Some(hash_token(body.key.trim()).as_str()) {
        s.auth.failed(&client);
        return err(StatusCode::UNAUTHORIZED, "That isn't the hub's key.");
    }
    let ua = headers.get("user-agent").and_then(|v| v.to_str().ok());
    if let Some(name) = body.device {
        let name: String = name.chars().take(60).collect();
        return match create_session(&s.hub, "device", "key", &name, ua).await {
            Ok(t) => Json(json!({ "token": t })).into_response(),
            Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };
    }
    match create_session(&s.hub, "browser", "key", "", ua).await {
        Ok(t) => (
            jar.add(session_cookie(&s.auth, t)),
            Json(json!({ "ok": true })),
        )
            .into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

pub async fn logout(State(s): State<AppState>, jar: CookieJar, headers: HeaderMap) -> Response {
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    for token in [jar.get(COOKIE).map(|c| c.value()), bearer]
        .into_iter()
        .flatten()
    {
        let id = hash_token(token);
        if session_exists(&s.hub, &id).await
            && let Err(e) = end_session(&s.hub, &id).await
        {
            let why = format!("couldn't sign out: {e:#}");
            return err(StatusCode::INTERNAL_SERVER_ERROR, &why);
        }
    }
    (
        jar.remove(Cookie::build((COOKIE, "")).path("/").build()),
        Json(json!({ "ok": true })),
    )
        .into_response()
}

pub async fn pair_start(State(s): State<AppState>, jar: CookieJar, headers: HeaderMap) -> Response {
    if !request_authorized(&s.hub, &s.auth, &jar, &headers, None).await {
        return err(StatusCode::UNAUTHORIZED, "Sign in first.");
    }
    use rand::RngExt;
    const ALPHA: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut rng = rand::rng();
    let code: String = (0..8)
        .map(|_| ALPHA[rng.random_range(0..ALPHA.len())] as char)
        .collect();
    let mut p = s.auth.pairing.lock().unwrap();
    p.retain(|_, t| t.elapsed() < Duration::from_secs(600));
    p.insert(code.clone(), Instant::now());
    Json(json!({ "code": code, "expires_in": 600 })).into_response()
}

#[derive(Deserialize)]
pub struct PairFinish {
    code: String,
}

pub async fn pair_finish(
    State(s): State<AppState>,
    headers: HeaderMap,
    ext: Extensions,
    Json(body): Json<PairFinish>,
) -> Response {
    let client = s.auth.client(&headers, &ext);
    if s.auth.locked_out(&client) {
        return too_many();
    }
    let code = body.code.trim().to_uppercase().replace(['-', ' '], "");
    let ok = {
        let mut p = s.auth.pairing.lock().unwrap();
        matches!(p.remove(&code), Some(t) if t.elapsed() < Duration::from_secs(600))
    };
    if !ok {
        s.auth.failed(&client);
        return err(
            StatusCode::UNAUTHORIZED,
            "That code isn't valid or has expired.",
        );
    }
    let ua = headers.get("user-agent").and_then(|v| v.to_str().ok());
    match create_session(&s.hub, "device", "pair", "", ua).await {
        Ok(t) => Json(json!({ "token": t })).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

#[derive(Default, Deserialize)]
pub struct MachinePairStart {
    #[serde(default)]
    name: Option<String>,
}

pub async fn pair_machine_start(
    State(s): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    body: Option<Json<MachinePairStart>>,
) -> Response {
    if !request_authorized(&s.hub, &s.auth, &jar, &headers, None).await {
        return err(StatusCode::UNAUTHORIZED, "Sign in first.");
    }
    let name = body.and_then(|Json(b)| b.name);
    let (code, expires_in) = s.hub.create_machine_pairing_code(name);
    Json(json!({
        "code": code,
        "expires_in": expires_in,
        "hub_url": s.hub.providers().hub_url,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct MachinePairFinish {
    code: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    computer_id: Option<String>,
    #[serde(default)]
    previous_token_hash: Option<String>,
}

fn pair_script(hub_url: &str, code: &str) -> String {
    include_str!("pair.sh")
        .replace("@HUB@", hub_url.trim_end_matches('/'))
        .replace("@CODE@", code)
}

fn script(text: String) -> Response {
    ([(CONTENT_TYPE, "text/x-shellscript; charset=utf-8")], text).into_response()
}

pub async fn pair_machine_script(
    State(s): State<AppState>,
    Path(code): Path<String>,
    headers: HeaderMap,
    ext: Extensions,
) -> Response {
    let client = s.auth.client(&headers, &ext);
    let refuse = |why: &str| script(format!("echo \"{why}\" >&2\nexit 1\n"));
    if s.auth.locked_out(&client) {
        return refuse("Too many wrong tries from here; try again in a minute.");
    }
    if !s.hub.pairing_code_works(&code) {
        s.auth.failed(&client);
        return refuse(
            "That code isn't valid or has expired. Get a new one in Corra under Settings, Machines.",
        );
    }
    script(pair_script(&s.hub.providers().hub_url, &code))
}

pub async fn pair_machine_runner(
    State(s): State<AppState>,
    Path(code): Path<String>,
    headers: HeaderMap,
    ext: Extensions,
) -> Response {
    let client = s.auth.client(&headers, &ext);
    if s.auth.locked_out(&client) {
        return too_many();
    }
    if !s.hub.pairing_code_works(&code) {
        s.auth.failed(&client);
        return StatusCode::UNAUTHORIZED.into_response();
    }
    crate::files::send_runner().await
}

pub async fn pair_machine_finish(
    State(s): State<AppState>,
    headers: HeaderMap,
    ext: Extensions,
    Json(body): Json<MachinePairFinish>,
) -> Response {
    let client = s.auth.client(&headers, &ext);
    if s.auth.locked_out(&client) {
        return too_many();
    }
    match s
        .hub
        .consume_machine_pairing_code(
            &body.code,
            body.name,
            body.computer_id,
            body.previous_token_hash,
        )
        .await
    {
        Ok(Some((m, token))) => Json(json!({
            "machine_id": m.id,
            "name": m.name,
            "token": token,
            "hub_url": s.hub.providers().hub_url,
        }))
        .into_response(),
        Ok(None) => {
            s.auth.failed(&client);
            err(
                StatusCode::UNAUTHORIZED,
                "That code isn't valid or has expired.",
            )
        }
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}
