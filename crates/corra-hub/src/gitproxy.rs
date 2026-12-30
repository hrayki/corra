use std::io::{BufReader, Read, Seek, SeekFrom, Write};

use anyhow::{Result, anyhow, bail};
use axum::body::Body;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use futures_util::{Stream, StreamExt};
use rusqlite::OptionalExtension;
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

use crate::auth::AppState;
use crate::providers::http::spelled;

const PUSH_GRANT_MS: i64 = 3_600_000;

fn machine_token(headers: &HeaderMap) -> Option<String> {
    let v = headers.get("authorization")?.to_str().ok()?;
    if let Some(t) = v.strip_prefix("Bearer ") {
        return Some(t.to_string());
    }
    let b = v.strip_prefix("Basic ")?;
    let decoded = base64::engine::general_purpose::STANDARD.decode(b).ok()?;
    let s = String::from_utf8(decoded).ok()?;
    Some(s.split_once(':')?.1.to_string())
}

fn denied(msg: &str) -> Response {
    (StatusCode::FORBIDDEN, format!("corra: {msg}\n")).into_response()
}

fn unauthorized() -> Response {
    let mut r = (
        StatusCode::UNAUTHORIZED,
        "corra: sign in with the machine's token\n",
    )
        .into_response();
    r.headers_mut().insert(
        "www-authenticate",
        HeaderValue::from_static("Basic realm=\"corra\""),
    );
    r
}

pub async fn proxy(
    State(s): State<AppState>,
    method: Method,
    headers: HeaderMap,
    Path(path): Path<String>,
    RawQuery(query): RawQuery,
    body: Body,
) -> Response {
    match handle(s, method, headers, path, query, body).await {
        Ok(r) => r,
        Err(e) => (StatusCode::BAD_GATEWAY, format!("corra: {e:#}\n")).into_response(),
    }
}

enum SpoolError {
    TooLarge,
    BadGzip,
    Io(anyhow::Error),
}

struct SpooledPush {
    file: std::fs::File,
    len: u64,
    header: Vec<u8>,
}

const MAX_HEADER_BYTES: usize = 4 << 20;

fn read_pkt_header(reader: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut header = Vec::new();
    loop {
        let mut len_buf = [0u8; 4];
        match reader.read_exact(&mut len_buf) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(header),
            Err(e) => return Err(e),
        }
        header.extend_from_slice(&len_buf);
        let Ok(len_s) = std::str::from_utf8(&len_buf) else {
            return Ok(header);
        };
        let Ok(len) = usize::from_str_radix(len_s, 16) else {
            return Ok(header);
        };
        if len == 0 {
            return Ok(header);
        }
        if len < 4 || header.len() + (len - 4) > MAX_HEADER_BYTES {
            return Ok(header);
        }
        let start = header.len();
        header.resize(start + len - 4, 0);
        match reader.read_exact(&mut header[start..]) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                header.truncate(start);
                return Ok(header);
            }
            Err(e) => return Err(e),
        }
    }
}

async fn spool_receive_pack(
    body: Body,
    gzipped: bool,
    limit: usize,
) -> std::result::Result<SpooledPush, SpoolError> {
    let std_file = tempfile::tempfile().map_err(|e| SpoolError::Io(e.into()))?;
    let mut file = tokio::fs::File::from_std(std_file);
    let mut stream = body.into_data_stream();
    let mut written: usize = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| SpoolError::Io(anyhow!("reading push body: {e}")))?;
        written = written.saturating_add(chunk.len());
        if written > limit {
            return Err(SpoolError::TooLarge);
        }
        file.write_all(&chunk)
            .await
            .map_err(|e| SpoolError::Io(e.into()))?;
    }
    file.flush().await.map_err(|e| SpoolError::Io(e.into()))?;
    let raw_file = file.into_std().await;
    tokio::task::spawn_blocking(move || inspect_spooled(raw_file, written as u64, gzipped, limit))
        .await
        .map_err(|e| SpoolError::Io(e.into()))?
}

fn inspect_spooled(
    mut raw_file: std::fs::File,
    raw_len: u64,
    gzipped: bool,
    limit: usize,
) -> std::result::Result<SpooledPush, SpoolError> {
    raw_file
        .seek(SeekFrom::Start(0))
        .map_err(|e| SpoolError::Io(e.into()))?;
    let (mut out_file, len) = if gzipped {
        let mut unpacked = tempfile::tempfile().map_err(|e| SpoolError::Io(e.into()))?;
        let mut dec = flate2::read::GzDecoder::new(BufReader::new(raw_file));
        let mut buf = [0u8; 64 * 1024];
        let mut total: usize = 0;
        loop {
            let n = dec.read(&mut buf).map_err(|_| SpoolError::BadGzip)?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n);
            if total > limit {
                return Err(SpoolError::TooLarge);
            }
            unpacked
                .write_all(&buf[..n])
                .map_err(|e| SpoolError::Io(e.into()))?;
        }
        unpacked.flush().map_err(|e| SpoolError::Io(e.into()))?;
        unpacked
            .seek(SeekFrom::Start(0))
            .map_err(|e| SpoolError::Io(e.into()))?;
        (unpacked, total as u64)
    } else {
        (raw_file, raw_len)
    };
    let header = read_pkt_header(&mut out_file).map_err(|e| SpoolError::Io(e.into()))?;
    out_file
        .seek(SeekFrom::Start(0))
        .map_err(|e| SpoolError::Io(e.into()))?;
    Ok(SpooledPush {
        file: out_file,
        len,
        header,
    })
}

async fn handle(
    s: AppState,
    method: Method,
    headers: HeaderMap,
    path: String,
    query: Option<String>,
    body: Body,
) -> Result<Response> {
    let Some(token) = machine_token(&headers) else {
        return Ok(unauthorized());
    };
    let m = match s.hub.verify_git_token(&token).await? {
        Some(m) => m,
        None => match s.hub.auth_machine_token(&token).await? {
            Some(m) => m,
            None => return Ok(unauthorized()),
        },
    };
    let mut parts = path.splitn(3, '/');
    let (Some(owner), Some(repo), rest) = (parts.next(), parts.next(), parts.next().unwrap_or(""))
    else {
        return Ok(denied("bad repository path"));
    };
    let repo = repo.trim_end_matches(".git");
    let full = format!("{owner}/{repo}");
    let service = match rest {
        "info/refs" => query
            .as_deref()
            .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("service=")))
            .unwrap_or("")
            .to_string(),
        "git-upload-pack" => "git-upload-pack".into(),
        "git-receive-pack" => "git-receive-pack".into(),
        _ => return Ok(denied("only git's smart HTTP protocol is served here")),
    };
    if service != "git-upload-pack" && service != "git-receive-pack" {
        return Ok(denied("unsupported git service"));
    }

    let mut projects = s.hub.machine_projects(m.id).await?;
    projects.retain(|p| p.trusted || has_repo(p, &full));
    let named = named_thread(&s, m.id, &headers).await;
    let own = named
        .as_ref()
        .and_then(|t| projects.iter().position(|p| p.id == t.project));
    let lent_to = match &named {
        Some(t) if own.is_none() && lends(&s, t.id, &full, false).await? => Some(t.id),
        Some(_) | None => None,
    };
    if lent_to.is_some() {
        projects.clear();
    } else if projects.is_empty() {
        return Ok(denied(&format!(
            "{full} isn't one of this machine's project repos"
        )));
    }
    if let Some(thread) = lent_to
        && service == "git-receive-pack"
        && !lends(&s, thread, &full, true).await?
    {
        return Ok(denied(&format!(
            "{full} is lent only to read, since the hub's GitHub account can't push to it"
        )));
    }
    let body = match lent_to {
        Some(_) if method == Method::POST => limited(body),
        Some(_) | None => body,
    };

    let gh = match crate::github_auth::token(&s.hub).await {
        Ok(t) => t,
        Err(e) => return Ok(denied(&format!("{e:#}"))),
    };

    if let Some(own) = own.filter(|_| rest == "git-receive-pack") {
        projects = vec![projects.swap_remove(own)];
    }

    let guards = lent_to.is_some() || !projects.iter().all(|p| p.trusted);
    let push = if rest == "git-receive-pack" && guards {
        let gzipped = headers
            .get("content-encoding")
            .and_then(|v| v.to_str().ok())
            == Some("gzip");
        let push = match spool_receive_pack(body, gzipped, MAX_PUSH_BYTES).await {
            Ok(p) => p,
            Err(SpoolError::TooLarge) => {
                return Ok(denied(&format!(
                    "the push is larger than {} MB unpacked",
                    MAX_PUSH_BYTES >> 20
                )));
            }
            Err(SpoolError::BadGzip) => return Ok(denied("couldn't unpack the push")),
            Err(SpoolError::Io(e)) => return Err(e),
        };
        let commands = match push_commands(&push.header) {
            Some(c) if !c.is_empty() => c,
            _ => return Ok(denied("couldn't read the push")),
        };
        let sideband = first_caps(&push.header)
            .split(' ')
            .any(|c| c == "side-band-64k" || c == "side-band");
        let refuse_all = |why: &dyn Fn(&str) -> Option<String>| -> Response {
            let refs: Vec<(String, String)> = commands
                .iter()
                .map(|(_, _, r)| {
                    let w = why(r).unwrap_or_else(|| {
                        "not pushed, since another ref in this push was refused".into()
                    });
                    (r.clone(), w)
                })
                .collect();
            rejected(&refs, sideband)
        };
        if commands.iter().any(|(_, _, r)| odd_ref(r)) {
            return Ok(refuse_all(&|r: &str| {
                odd_ref(r)
                    .then(|| format!("machines push branches and tags only, so {r} wasn't pushed"))
            }));
        }
        let mut allowed = None;
        while lent_to.is_some() || !projects.iter().all(|p| p.trusted || p.allow_main) {
            let default = match default_branch(&s, &full, &commands).await {
                Ok(b) => b,
                Err(e) => {
                    return Ok(denied(&format!(
                        "couldn't look up {full}'s default branch, so the push was refused: {e:#}"
                    )));
                }
            };
            let guarded: Vec<String> = commands
                .iter()
                .filter(|(_, _, r)| is_guarded(r, &default))
                .map(|(_, new, r)| describe(new, r))
                .collect();
            let asked = approval_key(&full, &commands, &default);
            let key = match lent_to {
                Some(t) => crate::hub::access::lent_push(t, &asked),
                None => asked,
            };
            if guarded.is_empty() || allowed.as_ref() == Some(&key) || granted(&s, &key).await {
                break;
            }
            if let Some(thread) = lent_to
                && !lends(&s, thread, &full, true).await?
            {
                return Ok(over(&full));
            }
            let shown = serde_json::json!({ "repo": full, "push": guarded });
            let asked = s
                .hub
                .push_answer(&key, &default, lent_to.map(|_| full.as_str()), async {
                    asking_thread(&s, m.id, &headers)
                        .await
                        .map(|(thread, turn)| (thread, turn, shown))
                })
                .await?;
            let answer = match asked {
                Some(rx) => push_answered(&s, rx).await,
                None => Err(format!(
                    "a push to {default} or a tag waits for a yes in one of this machine's threads, and it has none"
                )),
            };
            if let Err(why) = answer {
                return Ok(refuse_all(&|r: &str| {
                    is_guarded(r, &default).then(|| why.clone())
                }));
            }
            allowed = Some(key);
        }
        push
    } else {
        let body = match lent_to {
            Some(thread) if method == Method::POST => {
                let asked = match axum::body::to_bytes(body, MAX_ASKED_BYTES).await {
                    Ok(asked) => asked,
                    Err(e) => return Ok(denied(&format!("couldn't read the request: {e}"))),
                };
                if !lends(&s, thread, &full, false).await? {
                    return Ok(over(&full));
                }
                Body::from(asked)
            }
            Some(_) | None => body,
        };
        let url = format!(
            "{}/{full}.git/{rest}{}",
            crate::github_auth::web(&s.hub),
            query.map(|q| format!("?{q}")).unwrap_or_default()
        );
        let client = s.hub.git_http();
        let build = |token: &str| {
            let mut req = client
                .request(method.clone(), &url)
                .basic_auth("x-access-token", Some(token));
            for h in ["content-type", "accept", "git-protocol", "content-encoding"] {
                if let Some(v) = headers.get(h) {
                    req = req.header(h, v.clone());
                }
            }
            req.header("user-agent", "git/2 corra")
        };
        let moving = Moving::default();
        let resp = if method == Method::GET {
            let first = moving.answer(build(&gh)).await?;
            if first.status() == reqwest::StatusCode::UNAUTHORIZED
                && let Ok(fresh) = crate::github_auth::token_after_rejected(&s.hub, &gh).await
            {
                moving.answer(build(&fresh)).await?
            } else {
                first
            }
        } else {
            let sent = moving.counts(body.into_data_stream());
            moving
                .answer(build(&gh).body(reqwest::Body::wrap_stream(sent)))
                .await?
        };
        let status = StatusCode::from_u16(resp.status().as_u16())?;
        let mut out = Response::builder().status(status);
        for h in ["content-type", "cache-control", "expires", "pragma"] {
            if let Some(v) = resp.headers().get(h) {
                out = out.header(h, v.as_bytes());
            }
        }
        return Ok(out.body(until_it_stops(resp))?);
    };

    let url = format!(
        "{}/{full}.git/{rest}{}",
        crate::github_auth::web(&s.hub),
        query.map(|q| format!("?{q}")).unwrap_or_default()
    );
    let gh = crate::github_auth::token(&s.hub).await.unwrap_or(gh);
    let client = s.hub.git_http();
    let moving = Moving::default();
    let file = tokio::fs::File::from_std(push.file);
    let sent = moving.counts(ReaderStream::with_capacity(file, READ_BYTES));
    let mut req = client
        .request(method, &url)
        .basic_auth("x-access-token", Some(gh))
        .header("content-length", push.len)
        .body(reqwest::Body::wrap_stream(sent));
    for h in ["content-type", "accept", "git-protocol"] {
        if let Some(v) = headers.get(h) {
            req = req.header(h, v.clone());
        }
    }
    req = req.header("user-agent", "git/2 corra");
    if let Some(thread) = lent_to
        && !lends(&s, thread, &full, true).await?
    {
        return Ok(over(&full));
    }
    let resp = moving.answer(req).await?;
    let status = StatusCode::from_u16(resp.status().as_u16())?;
    let mut out = Response::builder().status(status);
    for h in ["content-type", "cache-control", "expires", "pragma"] {
        if let Some(v) = resp.headers().get(h) {
            out = out.header(h, v.as_bytes());
        }
    }
    Ok(out.body(until_it_stops(resp))?)
}

fn has_repo(p: &corra_proto::Project, full: &str) -> bool {
    p.repos
        .iter()
        .filter_map(|r| r.github.as_deref())
        .any(|g| g.eq_ignore_ascii_case(full))
}

async fn push_answered(
    s: &AppState,
    mut rx: crate::hub::PushAnswer,
) -> std::result::Result<(), String> {
    let mut shutdown = s.hub.subscribe_shutdown();
    let answer = async {
        loop {
            if let Some(a) = rx.borrow().clone() {
                return a;
            }
            tokio::select! {
                _ = shutdown.wait_for(|down| *down) => return Err("the hub is restarting; run the push again".to_string()),
                res = rx.changed() => {
                    if res.is_err() {
                        return Err("the push was cancelled".to_string());
                    }
                }
            }
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(240), answer)
        .await
        .unwrap_or_else(|_| {
            Err(
                "still waiting for a yes in the app; run the same push again once it's allowed"
                    .to_string(),
            )
        })
}

const MAX_PUSH_BYTES: usize = 256 << 20;
const MAX_ASKED_BYTES: usize = 16 << 20;
const LENT_UPLOAD: std::time::Duration = std::time::Duration::from_secs(10 * 60);

const READ_BYTES: usize = 64 << 10;
const STILL_FOR: std::time::Duration = std::time::Duration::from_secs(120);

#[derive(Clone, Default)]
struct Moving(std::sync::Arc<tokio::sync::Notify>);

impl Moving {
    fn counts<S: Stream>(&self, bytes: S) -> impl Stream<Item = S::Item> + use<S> {
        let moved = self.0.clone();
        bytes.inspect(move |_| moved.notify_one())
    }

    async fn answer(&self, request: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let still = async {
            while tokio::time::timeout(STILL_FOR, self.0.notified())
                .await
                .is_ok()
            {}
        };
        tokio::select! {
            answer = request.send() => Ok(answer?),
            () = still => bail!("GitHub didn't answer for {}", spelled(STILL_FOR)),
        }
    }
}

fn until_it_stops(answer: reqwest::Response) -> Body {
    let bytes = futures_util::stream::unfold(answer.bytes_stream(), |mut bytes| async move {
        let next = tokio::time::timeout(STILL_FOR, bytes.next()).await;
        let next = match next {
            Ok(next) => next?.map_err(std::io::Error::other),
            Err(_) => Err(std::io::Error::other("GitHub stopped sending")),
        };
        Some((next, bytes))
    });
    Body::from_stream(bytes)
}

fn over(full: &str) -> Response {
    denied(&format!("this thread's access to {full} has ended"))
}

fn limited(body: Body) -> Body {
    let late = tokio::time::Instant::now() + LENT_UPLOAD;
    let stream = futures_util::stream::unfold(body.into_data_stream(), move |mut s| async move {
        let next = tokio::time::timeout_at(late, s.next())
            .await
            .unwrap_or_else(|_| Some(Err(axum::Error::new("the upload took over 10 minutes"))));
        next.map(|chunk| (chunk, s))
    });
    Body::from_stream(stream)
}

async fn lends(
    s: &AppState,
    thread: corra_proto::ThreadId,
    full: &str,
    push: bool,
) -> Result<bool> {
    Ok(s.hub
        .lent_repos(thread)
        .await?
        .iter()
        .any(|(r, may_push)| r.eq_ignore_ascii_case(full) && (*may_push || !push)))
}

pub fn approval_key(full: &str, commands: &[(String, String, String)], default: &str) -> String {
    let mut exact: Vec<String> = commands
        .iter()
        .filter(|(_, _, r)| is_guarded(r, default))
        .map(|(old, new, r)| format!("{r} {old} {new}"))
        .collect();
    exact.sort();
    format!("{}|{}", full.to_lowercase(), exact.join("|"))
}

fn pkt(out: &mut Vec<u8>, data: &[u8]) {
    out.extend(format!("{:04x}", data.len() + 4).as_bytes());
    out.extend(data);
}

fn first_caps(body: &[u8]) -> String {
    let Some(len) = body
        .get(0..4)
        .and_then(|l| std::str::from_utf8(l).ok())
        .and_then(|l| usize::from_str_radix(l, 16).ok())
    else {
        return String::new();
    };
    let line = body.get(4..len).unwrap_or_default();
    match line.iter().position(|b| *b == 0) {
        Some(i) => String::from_utf8_lossy(&line[i + 1..]).trim().to_string(),
        None => String::new(),
    }
}

fn rejected(refs: &[(String, String)], sideband: bool) -> Response {
    let mut report = vec![];
    pkt(&mut report, b"unpack ok\n");
    for (r, why) in refs {
        let why = why.replace('\n', " ");
        pkt(&mut report, format!("ng {r} {why}\n").as_bytes());
    }
    report.extend(b"0000");
    let body = if sideband {
        let mut out = vec![];
        for chunk in report.chunks(65000) {
            let mut d = vec![1u8];
            d.extend(chunk);
            pkt(&mut out, &d);
        }
        out.extend(b"0000");
        out
    } else {
        report
    };
    (
        StatusCode::OK,
        [("content-type", "application/x-git-receive-pack-result")],
        body,
    )
        .into_response()
}

async fn granted(s: &AppState, key: &str) -> bool {
    let key = key.to_owned();
    s.hub
        .db()
        .read(move |c| {
            c.query_row(
                "SELECT 1 FROM push_grants WHERE key = ?1 AND at > ?2",
                rusqlite::params![key, corra_proto::now_ms() - PUSH_GRANT_MS],
                |_| Ok(()),
            )
            .optional()
        })
        .await
        .is_ok_and(|found| found.is_some())
}

fn odd_ref(r: &str) -> bool {
    !(r.starts_with("refs/heads/") || r.starts_with("refs/tags/"))
        || r.contains(|c: char| c == ' ' || c.is_control())
}

pub fn is_guarded(r: &str, default: &str) -> bool {
    r.starts_with("refs/tags/") || r.strip_prefix("refs/heads/") == Some(default)
}

fn describe(new: &str, r: &str) -> String {
    let name = r
        .strip_prefix("refs/heads/")
        .or_else(|| r.strip_prefix("refs/tags/"))
        .unwrap_or(r);
    let kind = if r.starts_with("refs/tags/") {
        "tag"
    } else {
        "branch"
    };
    if new.chars().all(|c| c == '0') {
        format!("delete {kind} {name}")
    } else {
        format!("{kind} {name} → {}", &new[..new.len().min(8)])
    }
}

async fn named_thread(
    s: &AppState,
    machine: corra_proto::MachineId,
    headers: &HeaderMap,
) -> Option<corra_proto::Thread> {
    let named = headers.get("x-corra-thread")?.to_str().ok()?;
    let thread = s.hub.db().thread(named.trim().parse().ok()?).await.ok()??;
    (thread.machine == Some(machine) && thread.hidden_at.is_none()).then_some(thread)
}

pub async fn asking_thread(
    s: &AppState,
    machine: corra_proto::MachineId,
    headers: &HeaderMap,
) -> Option<(corra_proto::ThreadId, String)> {
    let turn_of = async |tid: corra_proto::ThreadId| -> Option<String> {
        let events = s.hub.db().last_turns_started(tid, 1).await.ok()?;
        events.iter().find_map(|e| match &e.event {
            corra_proto::Event::TurnStarted { turn, .. } => Some(turn.clone()),
            _ => None,
        })
    };
    if let Some(t) = named_thread(s, machine, headers).await
        && let Some(turn) = turn_of(t.id).await
    {
        return Some((t.id, turn));
    }
    let t = s
        .hub
        .db()
        .threads()
        .await
        .ok()?
        .into_iter()
        .filter(|t| t.machine == Some(machine) && t.hidden_at.is_none())
        .max_by_key(|t| {
            (
                matches!(
                    t.status,
                    corra_proto::ThreadStatus::Running | corra_proto::ThreadStatus::Waiting
                ),
                t.updated_at,
            )
        })?;
    Some((t.id, turn_of(t.id).await?))
}

pub fn push_commands(body: &[u8]) -> Option<Vec<(String, String, String)>> {
    let mut out = vec![];
    let mut i = 0;
    loop {
        let len_s = std::str::from_utf8(body.get(i..i + 4)?).ok()?;
        let len = usize::from_str_radix(len_s, 16).ok()?;
        if len == 0 {
            return Some(out);
        }
        if len < 4 || i + len > body.len() {
            return None;
        }
        let line = &body[i + 4..i + len];
        let line = line.split(|b| *b == 0).next().unwrap_or(line);
        let text = String::from_utf8_lossy(line).trim_end().to_string();
        i += len;
        if text.starts_with("shallow ") {
            continue;
        }
        if text == "push-cert" || text.starts_with("push-cert") {
            return None;
        }
        let mut it = text.splitn(3, ' ');
        match (it.next(), it.next(), it.next()) {
            (Some(o), Some(n), Some(r))
                if o.len() >= 40
                    && n.len() >= 40
                    && o.chars().chain(n.chars()).all(|c| c.is_ascii_hexdigit()) =>
            {
                out.push((o.to_string(), n.to_string(), r.to_string()))
            }
            _ => return None,
        }
    }
}

fn moves_a_branch((old, _, r): &(String, String, String)) -> bool {
    r.starts_with("refs/heads/") && old.chars().any(|c| c != '0')
}

async fn default_branch(
    s: &AppState,
    full: &str,
    commands: &[(String, String, String)],
) -> Result<String> {
    let known = known_default_branch(s, full).await?;
    let unsure = |known: &str| {
        commands
            .iter()
            .any(|c| moves_a_branch(c) && !is_guarded(&c.2, known))
    };
    if let Some(known) = known
        && !unsure(&known)
    {
        return Ok(known);
    }
    let v = crate::github::Api::new(&s.hub)
        .await?
        .call(Method::GET, &format!("/repos/{full}"), None)
        .await?;
    let b = v["default_branch"]
        .as_str()
        .ok_or_else(|| anyhow!("no default branch"))?
        .to_string();
    let (repo, saved) = (full.to_owned(), b.clone());
    s.hub.db().write(move |c| {
        c.execute(
            "INSERT INTO default_branches (repo, branch, at) VALUES (?1, ?2, ?3) ON CONFLICT(repo) DO UPDATE SET branch = excluded.branch, at = excluded.at",
            rusqlite::params![repo, saved, corra_proto::now_ms()],
        )
    }).await?;
    Ok(b)
}

async fn known_default_branch(s: &AppState, full: &str) -> Result<Option<String>> {
    let repo = full.to_owned();
    s.hub
        .db()
        .read(move |c| {
            c.query_row(
                "SELECT branch FROM default_branches WHERE repo = ?1 AND at > ?2",
                rusqlite::params![repo, corra_proto::now_ms() - 86_400_000],
                |r| r.get(0),
            )
            .optional()
        })
        .await
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[tokio::test]
    async fn a_push_past_the_limit_is_refused_packed_or_unpacked() {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        gz.write_all(&vec![0u8; 4 << 20]).unwrap();
        let bomb = gz.finish().unwrap();
        assert!(bomb.len() < 16 << 10, "{} bytes", bomb.len());
        let unpacked = spool_receive_pack(Body::from(bomb), true, 1 << 20).await;
        assert!(matches!(unpacked, Err(SpoolError::TooLarge)));
        let raw = spool_receive_pack(Body::from(vec![0u8; 2048]), false, 1024).await;
        assert!(matches!(raw, Err(SpoolError::TooLarge)));
    }
}
