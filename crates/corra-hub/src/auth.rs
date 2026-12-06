use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use axum::Json;
use axum::extract::{ConnectInfo, State};
use axum::http::{Extensions, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use corra_proto::now_ms;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::hub::{HubRef, Outbound, hash_token, new_token};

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
    fn client(&self, headers: &HeaderMap, ext: &Extensions) -> String {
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

    fn locked_out(&self, client: &str) -> bool {
        let mut f = self.failures.lock().unwrap();
        f.retain(|_, (since, _)| since.elapsed() < WRONG_WINDOW);
        f.get(client).is_some_and(|(_, n)| *n >= WRONG_TRIES)
    }

    fn failed(&self, client: &str) {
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

pub fn load_access_key(hub: &HubRef, auth: &Auth, data: &std::path::Path) -> Result<()> {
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
    if hub.db.kv_get("access_key")?.as_deref() != Some(hash.as_str()) {
        for k in hub.db.kv_keys("session:")? {
            let _ = hub.db.kv_delete(&k);
        }
        for k in hub.db.kv_keys("push:")? {
            let _ = hub.db.kv_delete(&k);
        }
        hub.db.kv_set("access_key", &hash)?;
        tracing::info!("the access key is new, so every earlier sign-in was signed out");
    }
    *auth.key_hash.lock().unwrap() = Some(hash);
    Ok(())
}

pub fn session_valid(hub: &HubRef, token: &str) -> bool {
    let key = format!("session:{}", hash_token(token));
    match hub.db.kv_get(&key) {
        Ok(Some(v)) => {
            let v: Value = serde_json::from_str(&v).unwrap_or_default();
            v["expires"].as_i64().unwrap_or(0) > now_ms()
        }
        _ => false,
    }
}

pub fn list_sessions(hub: &HubRef, current: Option<&str>) -> Result<Value> {
    let mut out = vec![];
    for key in hub.db.kv_keys("session:")? {
        let Some(v) = hub.db.kv_get(&key)? else {
            continue;
        };
        let v: Value = serde_json::from_str(&v).unwrap_or_default();
        let id = key.trim_start_matches("session:");
        if v["expires"].as_i64().unwrap_or(0) <= now_ms() {
            let _ = hub.db.kv_delete(&key);
            let _ = crate::notify::unsubscribe(hub, id);
            continue;
        }
        let d = describe_session(&v);
        out.push(json!({
            "id": id,
            "current": current == Some(id),
            "push": crate::notify::subscribed(hub, id),
            "method": d.method,
            "title": d.title,
            "form": d.form,
            "created": v["created"],
            "used": v["used"],
            "expires": v["expires"],
        }));
    }
    out.sort_by_key(|v| {
        (
            !v["current"].as_bool().unwrap_or(false),
            -v["created"].as_i64().unwrap_or(0),
        )
    });
    Ok(json!(out))
}

pub fn session_exists(hub: &HubRef, id: &str) -> bool {
    matches!(hub.db.kv_get(&format!("session:{id}")), Ok(Some(_)))
}

pub fn touch_session(hub: &HubRef, id: &str) {
    let key = format!("session:{id}");
    let Ok(Some(v)) = hub.db.kv_get(&key) else {
        return;
    };
    let Ok(mut v) = serde_json::from_str::<Value>(&v) else {
        return;
    };
    v["used"] = json!(now_ms());
    let _ = hub.db.kv_set(&key, &v.to_string());
}

fn end_session(hub: &HubRef, id: &str) -> Result<()> {
    let _ = crate::notify::unsubscribe(hub, id);
    hub.db.kv_delete(&format!("session:{id}"))?;
    hub.publish(Outbound::SignedOut(id.to_string()));
    Ok(())
}

pub fn revoke_session(hub: &HubRef, id: &str) -> Result<()> {
    if id.len() != 64 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        anyhow::bail!("no such session");
    }
    end_session(hub, id)
}

pub fn create_device_session(db: &crate::db::Db, name: &str) -> Result<String> {
    let token = new_token("cs");
    let expires = now_ms() + SESSION_DAYS * 86_400_000;
    db.kv_set(
        &format!("session:{}", hash_token(&token)),
        &json!({
            "kind": "device",
            "method": "cli",
            "name": name,
            "created": now_ms(),
            "expires": expires,
        })
        .to_string(),
    )?;
    Ok(token)
}

fn create_session(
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
    let device = ua.map(parse_ua).unwrap_or_default();
    let token = new_token("cs");
    let expires = now_ms() + SESSION_DAYS * 86_400_000;
    hub.db.kv_set(
        &format!("session:{}", hash_token(&token)),
        &json!({
            "kind": kind,
            "method": method,
            "name": name,
            "browser": device.browser,
            "os": device.os,
            "form": device.form,
            "created": now_ms(),
            "expires": expires,
        })
        .to_string(),
    )?;
    Ok(token)
}

#[derive(Default, Debug, PartialEq)]
pub struct UaDevice {
    pub browser: Option<&'static str>,
    pub os: Option<&'static str>,
    pub form: Option<&'static str>,
}

pub fn parse_ua(ua: &str) -> UaDevice {
    let has = |s: &str| ua.contains(s);
    let full = has("Chrome/") || has("Firefox/") || has("Safari/") || has("Mobile");
    let (os, form) = if has("iPhone") || has("iPod") {
        (Some("iPhone"), Some("phone"))
    } else if has("iPad") {
        (Some("iPad"), Some("tablet"))
    } else if has("Android") {
        let tablet = full && !has("Mobile");
        (
            Some("Android"),
            Some(if tablet { "tablet" } else { "phone" }),
        )
    } else if has("CrOS") {
        (Some("ChromeOS"), Some("desktop"))
    } else if has("Windows") {
        (Some("Windows"), Some("desktop"))
    } else if has("Macintosh") || has("Mac OS X") {
        (Some("macOS"), Some("desktop"))
    } else if has("Linux") || has("X11") {
        (Some("Linux"), Some("desktop"))
    } else {
        (None, None)
    };
    let ios = matches!(os, Some("iPhone" | "iPad"));
    let browser = if has("Edg/") || has("EdgA/") || has("EdgiOS/") {
        Some("Edge")
    } else if has("OPR/") || has("OPiOS/") {
        Some("Opera")
    } else if has("SamsungBrowser/") {
        Some("Samsung Internet")
    } else if has("Firefox/") || has("FxiOS/") {
        Some("Firefox")
    } else if has("CriOS/") || has("Chrome/") || has("Chromium/") {
        Some("Chrome")
    } else if has("Safari/") || (ios && has("AppleWebKit/")) {
        Some("Safari")
    } else {
        None
    };
    UaDevice { browser, os, form }
}

pub struct SessionLook {
    pub method: &'static str,
    pub title: String,
    pub form: Option<String>,
}

pub fn describe_session(v: &Value) -> SessionLook {
    let s = |k: &str| v[k].as_str().filter(|x| !x.is_empty()).map(str::to_string);
    let name = s("name").unwrap_or_default();
    let raw_ua = name.starts_with("Mozilla/");
    let method = match v["method"].as_str() {
        Some("key") => "key",
        Some("pair") => "pair",
        Some("cli") => "cli",
        _ if v["kind"] == "browser" => "key",
        _ if raw_ua => "pair",
        _ => "cli",
    };
    let (mut browser, mut os, mut form) = (s("browser"), s("os"), s("form"));
    if browser.is_none() && os.is_none() {
        if raw_ua {
            let d = parse_ua(&name);
            browser = d.browser.map(String::from);
            os = d.os.map(String::from);
            form = d.form.map(String::from);
        } else if v["kind"] == "browser"
            && let Some((b, o)) = name.split_once(" on ")
        {
            browser = Some(b.to_string()).filter(|b| b != "a browser");
            os = match o {
                "unknown system" => None,
                "Mac OS" => Some("macOS".into()),
                o => Some(o.to_string()),
            };
            form = os.as_deref().map(|o| {
                match o {
                    "iPhone" | "Android" => "phone",
                    _ => "desktop",
                }
                .to_string()
            });
        }
    }
    let title = match (&browser, &os) {
        _ if v["kind"] == "device" && !raw_ua && !name.is_empty() => name.clone(),
        (Some(b), Some(o)) => format!("{b} on {o}"),
        (None, Some(o)) => o.clone(),
        (Some(b), None) => b.clone(),
        (None, None) if method == "key" => "A browser".into(),
        (None, None) => "A device".into(),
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

pub fn request_authorized(
    hub: &HubRef,
    auth: &Auth,
    jar: &CookieJar,
    headers: &HeaderMap,
    query_token: Option<&str>,
) -> bool {
    request_session(hub, auth, jar, headers, query_token).is_some()
}

pub fn request_session(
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
    let found = [jar.get(COOKIE).map(|c| c.value()), bearer, query_token]
        .into_iter()
        .flatten()
        .find(|t| session_valid(hub, t))
        .map(hash_token);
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
}

pub async fn state(State(s): State<AppState>, jar: CookieJar, headers: HeaderMap) -> Response {
    Json(json!({
        "signed_in": request_authorized(&s.hub, &s.auth, &jar, &headers, None),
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
        return match create_session(&s.hub, "device", "key", &name, ua) {
            Ok(t) => Json(json!({ "token": t })).into_response(),
            Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };
    }
    match create_session(&s.hub, "browser", "key", "", ua) {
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
        if session_exists(&s.hub, &id) {
            let _ = end_session(&s.hub, &id);
        }
    }
    (
        jar.remove(Cookie::build((COOKIE, "")).path("/").build()),
        Json(json!({ "ok": true })),
    )
        .into_response()
}

pub async fn pair_start(State(s): State<AppState>, jar: CookieJar, headers: HeaderMap) -> Response {
    if !request_authorized(&s.hub, &s.auth, &jar, &headers, None) {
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
    match create_session(&s.hub, "device", "pair", "", ua) {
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
    if !request_authorized(&s.hub, &s.auth, &jar, &headers, None) {
        return err(StatusCode::UNAUTHORIZED, "Sign in first.");
    }
    let name = body.and_then(|Json(b)| b.name);
    let (code, expires_in) = s.hub.create_machine_pairing_code(name);
    Json(json!({
        "code": code,
        "expires_in": expires_in,
        "hub_url": s.hub.providers.hub_url,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct MachinePairFinish {
    code: String,
    #[serde(default)]
    name: Option<String>,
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
    match s.hub.consume_machine_pairing_code(&body.code, body.name) {
        Ok(Some((m, token))) => Json(json!({
            "machine_id": m.id,
            "name": m.name,
            "token": token,
            "hub_url": s.hub.providers.hub_url,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn look(
        ua: &str,
    ) -> (
        Option<&'static str>,
        Option<&'static str>,
        Option<&'static str>,
    ) {
        let d = parse_ua(ua);
        (d.browser, d.os, d.form)
    }

    #[test]
    fn real_user_agents_name_their_browser_and_system() {
        assert_eq!(
            look(
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
            ),
            (Some("Chrome"), Some("Linux"), Some("desktop"))
        );
        assert_eq!(
            look(
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1"
            ),
            (Some("Safari"), Some("iPhone"), Some("phone"))
        );
        assert_eq!(
            look(
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/131.0.6778.73 Mobile/15E148 Safari/604.1"
            ),
            (Some("Chrome"), Some("iPhone"), Some("phone"))
        );
        assert_eq!(
            look(
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148"
            ),
            (Some("Safari"), Some("iPhone"), Some("phone"))
        );
        assert_eq!(
            look(
                "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36"
            ),
            (Some("Chrome"), Some("Android"), Some("phone"))
        );
        assert_eq!(
            look(
                "Mozilla/5.0 (Linux; Android 14; SM-X710) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
            ),
            (Some("Chrome"), Some("Android"), Some("tablet"))
        );
        assert_eq!(
            look(
                "Mozilla/5.0 (Linux; Android 14; SAMSUNG SM-S918B) AppleWebKit/537.36 (KHTML, like Gecko) SamsungBrowser/26.0 Chrome/122.0.0.0 Mobile Safari/537.36"
            ),
            (Some("Samsung Internet"), Some("Android"), Some("phone"))
        );
        assert_eq!(
            look(
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15"
            ),
            (Some("Safari"), Some("macOS"), Some("desktop"))
        );
        assert_eq!(
            look(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0"
            ),
            (Some("Edge"), Some("Windows"), Some("desktop"))
        );
        assert_eq!(
            look("Mozilla/5.0 (X11; Ubuntu; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0"),
            (Some("Firefox"), Some("Linux"), Some("desktop"))
        );
        assert_eq!(look("curl/8.5.0"), (None, None, None));
    }

    #[test]
    fn sessions_from_before_the_method_was_stored_still_read() {
        let old = |v: Value| {
            let d = describe_session(&v);
            (d.method, d.title, d.form)
        };
        assert_eq!(
            old(json!({ "kind": "browser", "name": "Chrome on Linux" })),
            ("key", "Chrome on Linux".into(), Some("desktop".into()))
        );
        assert_eq!(
            old(json!({ "kind": "browser", "name": "Safari on Mac OS" })),
            ("key", "Safari on macOS".into(), Some("desktop".into()))
        );
        assert_eq!(
            old(json!({ "kind": "browser", "name": "a browser on unknown system" })),
            ("key", "A browser".into(), None)
        );
        assert_eq!(
            old(
                json!({ "kind": "device", "name": "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) Apple" })
            ),
            ("pair", "iPhone".into(), Some("phone".into()))
        );
        assert_eq!(
            old(
                json!({ "kind": "device", "name": "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML" })
            ),
            ("pair", "Android".into(), Some("phone".into()))
        );
        assert_eq!(
            old(json!({ "kind": "device", "name": "pixel" })),
            ("cli", "pixel".into(), None)
        );
    }
}
