use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use corra_proto::runner::{RunnerMsg, RunnerRequest};
use corra_proto::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

#[derive(Default)]
struct Shelf {
    files: HashMap<(String, String), files::SessionFile>,
    chunks: HashMap<String, Vec<u8>>,
    puts: Vec<(String, String)>,
}

type ShelfRef = Arc<Mutex<Shelf>>;

impl Shelf {
    fn file(&self, thread: ThreadId, path: &str) -> Option<Vec<u8>> {
        let f = self.files.get(&(thread.to_string(), path.to_string()))?;
        Some(
            f.chunks
                .iter()
                .flat_map(|c| self.chunks[c].clone())
                .collect(),
        )
    }

    fn sent(&self, thread: ThreadId) -> usize {
        let t = thread.to_string();
        self.puts.iter().filter(|(p, _)| *p == t).count()
    }
}

struct Slow {
    thread: String,
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

async fn answer(sock: &mut tokio::net::TcpStream, status: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    if sock.write_all(head.as_bytes()).await.is_err() || sock.write_all(body).await.is_err() {
        eprintln!("the runner hung up before the answer");
    }
}

async fn request(sock: &mut tokio::net::TcpStream) -> Option<(String, String, Vec<u8>)> {
    let mut buf = vec![0u8; 64 * 1024];
    let mut got = Vec::new();
    let header_end = loop {
        let n = sock.read(&mut buf).await.unwrap_or(0);
        if n == 0 {
            return None;
        }
        got.extend_from_slice(&buf[..n]);
        if let Some(pos) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&got[..header_end]).to_string();
    let content_len: usize = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0);
    while got.len() - header_end < content_len {
        let n = sock.read(&mut buf).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        got.extend_from_slice(&buf[..n]);
    }
    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("").to_string();
    let path = first.next().unwrap_or("").to_string();
    Some((
        method,
        path,
        got[header_end..header_end + content_len].to_vec(),
    ))
}

async fn serve_one(mut sock: tokio::net::TcpStream, shelf: ShelfRef, slow: Option<Arc<Slow>>) {
    let Some((method, path, body)) = request(&mut sock).await else {
        return;
    };
    let path = path.split('?').next().unwrap_or_default();
    let parts: Vec<&str> = path.trim_start_matches("/runner/").split('/').collect();
    match (method.as_str(), parts.as_slice()) {
        ("GET", ["files", t]) => {
            let list: Vec<files::SessionFile> = shelf
                .lock()
                .unwrap()
                .files
                .iter()
                .filter(|((th, _), _)| th == t)
                .map(|(_, f)| f.clone())
                .collect();
            answer(&mut sock, "200 OK", &serde_json::to_vec(&list).unwrap()).await;
        }
        ("POST", ["chunks", _]) => {
            let needed: files::Needed = serde_json::from_slice(&body).unwrap();
            let missing = {
                let have = &shelf.lock().unwrap().chunks;
                files::Missing {
                    missing: needed
                        .chunks
                        .into_iter()
                        .filter(|c| !have.contains_key(c))
                        .collect(),
                    uploads: Default::default(),
                }
            };
            answer(&mut sock, "200 OK", &serde_json::to_vec(&missing).unwrap()).await;
        }
        ("POST", ["chunks", _, "links"]) => answer(&mut sock, "200 OK", b"{\"links\":{}}").await,
        ("PUT", ["chunk", t, sha]) => {
            if let Some(slow) = slow.filter(|s| s.thread == *t) {
                slow.started.notify_one();
                slow.release.notified().await;
            }
            {
                let mut shelf = shelf.lock().unwrap();
                shelf.chunks.insert(sha.to_string(), body);
                shelf.puts.push((t.to_string(), sha.to_string()));
            }
            answer(&mut sock, "204 No Content", b"").await;
        }
        ("GET", ["chunk", _, sha]) => {
            let bytes = shelf.lock().unwrap().chunks.get(*sha).cloned();
            match bytes {
                Some(b) => answer(&mut sock, "200 OK", &b).await,
                None => answer(&mut sock, "404 Not Found", b"").await,
            }
        }
        ("PUT", ["files", t]) => {
            let saved: Vec<files::SessionFile> = serde_json::from_slice(&body).unwrap();
            {
                let mut shelf = shelf.lock().unwrap();
                for f in saved {
                    assert!(f.chunks.iter().all(|c| shelf.chunks.contains_key(c)));
                    shelf.files.insert((t.to_string(), f.path.clone()), f);
                }
            }
            answer(&mut sock, "200 OK", b"{}").await;
        }
        _ => answer(&mut sock, "404 Not Found", b"").await,
    }
}

async fn fake_hub(shelf: ShelfRef, slow: Option<Slow>) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let slow = slow.map(Arc::new);
    let server = tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            tokio::spawn(serve_one(sock, shelf.clone(), slow.clone()));
        }
    });
    (url, server)
}

#[tokio::test]
async fn sync_replaces_mutable_same_size_files_and_appends_jsonl_without_blocking_other_threads() {
    let shelf: ShelfRef = Default::default();
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let t_slow = new_id();
    let t_fast = new_id();
    let (url, server) = fake_hub(
        shelf.clone(),
        Some(Slow {
            thread: t_slow.to_string(),
            started: started.clone(),
            release: release.clone(),
        }),
    )
    .await;

    let sync = corra_runner::sync::Syncer::new(
        &url,
        "tok",
        corra_host::Transfers::for_host(corra_host::Host::read()),
    );
    let dir = tempfile::tempdir().unwrap();
    let db_file = dir.path().join("state.db");
    let log_file = dir.path().join("session.jsonl");
    tokio::fs::write(&db_file, b"AAAA1111").await.unwrap();
    tokio::fs::write(&log_file, b"line1\n").await.unwrap();

    sync.upload(
        AgentKind::Claude,
        t_fast,
        dir.path(),
        vec![db_file.clone(), log_file.clone()],
    )
    .await
    .unwrap();
    assert_eq!(
        shelf.lock().unwrap().file(t_fast, "state.db").unwrap(),
        b"AAAA1111"
    );

    tokio::fs::write(&db_file, b"BBBB2222").await.unwrap();
    tokio::fs::write(&log_file, b"line1\nline2\n")
        .await
        .unwrap();
    sync.upload(
        AgentKind::Claude,
        t_fast,
        dir.path(),
        vec![db_file.clone(), log_file.clone()],
    )
    .await
    .unwrap();
    assert_eq!(
        shelf.lock().unwrap().file(t_fast, "state.db").unwrap(),
        b"BBBB2222",
        "in-place same-size mutable file edit was skipped or corrupted"
    );
    assert_eq!(
        shelf.lock().unwrap().file(t_fast, "session.jsonl").unwrap(),
        b"line1\nline2\n"
    );
    let sent = shelf.lock().unwrap().sent(t_fast);
    assert_eq!(sent, 4, "each version of each file once");

    sync.upload(AgentKind::Claude, t_fast, dir.path(), vec![db_file.clone()])
        .await
        .unwrap();
    assert_eq!(
        shelf.lock().unwrap().sent(t_fast),
        sent,
        "sent an unchanged file"
    );

    tokio::fs::write(&db_file, b"STALE000").await.unwrap();
    assert_eq!(
        sync.restore(AgentKind::Claude, t_fast, dir.path())
            .await
            .unwrap(),
        0
    );
    assert_eq!(tokio::fs::read(&db_file).await.unwrap(), b"STALE000");
    tokio::fs::write(&db_file, b"BBBB2222").await.unwrap();

    let slow_file = dir.path().join("slow.db");
    let fast2 = dir.path().join("other.db");
    tokio::fs::write(&slow_file, b"slow").await.unwrap();
    tokio::fs::write(&fast2, b"fast").await.unwrap();
    let sync2 = sync.clone();
    let dir_path = dir.path().to_path_buf();
    let slow_task = tokio::spawn(async move {
        sync2
            .upload(AgentKind::Claude, t_slow, &dir_path, vec![slow_file])
            .await
    });
    started.notified().await;
    tokio::time::timeout(
        Duration::from_secs(2),
        sync.upload(AgentKind::Claude, t_fast, dir.path(), vec![fast2]),
    )
    .await
    .expect("upload on t_fast was blocked by t_slow")
    .unwrap();
    release.notify_one();
    slow_task.await.unwrap().unwrap();
    server.abort();
}

#[tokio::test]
async fn an_export_and_its_upload_run_alone_for_their_thread() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let shelf: ShelfRef = Default::default();
    let (url, server) = fake_hub(shelf.clone(), None).await;
    let sync = corra_runner::sync::Syncer::new(
        &url,
        "tok",
        corra_host::Transfers::for_host(corra_host::Host::read()),
    );
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("ses.json");
    let thread = new_id();
    let inside = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    let second_in = Arc::new(AtomicBool::new(false));

    let first = {
        let (sync, base, file) = (sync.clone(), dir.path().to_path_buf(), file.clone());
        let (inside, gate) = (inside.clone(), gate.clone());
        tokio::spawn(async move {
            sync.upload_after(AgentKind::Claude, thread, &base, async {
                inside.notify_one();
                gate.notified().await;
                tokio::fs::write(&file, b"first").await?;
                Ok(vec![file.clone()])
            })
            .await
        })
    };
    inside.notified().await;
    let mut second = {
        let (sync, base, file) = (sync.clone(), dir.path().to_path_buf(), file.clone());
        let second_in = second_in.clone();
        tokio::spawn(async move {
            sync.upload_after(AgentKind::Claude, thread, &base, async {
                second_in.store(true, Ordering::SeqCst);
                tokio::fs::write(&file, b"second").await?;
                Ok(vec![file.clone()])
            })
            .await
        })
    };
    tokio::time::pause();
    let early = tokio::time::timeout(Duration::from_millis(300), &mut second).await;
    tokio::time::resume();
    assert!(early.is_err());
    assert!(
        !second_in.load(Ordering::SeqCst),
        "a second export started while the first was still running"
    );
    gate.notify_one();
    first.await.unwrap().unwrap();
    second.await.unwrap().unwrap();
    assert_eq!(
        shelf.lock().unwrap().file(thread, "ses.json").unwrap(),
        b"second"
    );
    server.abort();
}

#[tokio::test]
async fn a_restore_clears_old_exports_only_once_a_running_save_is_done() {
    let shelf: ShelfRef = Default::default();
    let (url, server) = fake_hub(shelf.clone(), None).await;
    let sync = corra_runner::sync::Syncer::new(
        &url,
        "tok",
        corra_host::Transfers::for_host(corra_host::Host::read()),
    );
    let dir = tempfile::tempdir().unwrap();
    let exports = dir.path().join("corra").join("ses_1");
    std::fs::create_dir_all(&exports).unwrap();
    let file = exports.join("ses_1.json");
    let thread = new_id();
    let inside = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    let saving = {
        let (sync, base, file) = (sync.clone(), dir.path().to_path_buf(), file.clone());
        let (inside, gate) = (inside.clone(), gate.clone());
        tokio::spawn(async move {
            sync.upload_after(AgentKind::Claude, thread, &base, async {
                inside.notify_one();
                gate.notified().await;
                tokio::fs::write(&file, b"saved").await?;
                Ok(vec![file.clone()])
            })
            .await
        })
    };
    inside.notified().await;
    let mut restoring = {
        let (sync, base, stale) = (sync.clone(), dir.path().to_path_buf(), exports.clone());
        tokio::spawn(async move {
            sync.restore_replacing(AgentKind::Claude, thread, &base, &[stale])
                .await
        })
    };
    tokio::time::pause();
    let early = tokio::time::timeout(Duration::from_millis(300), &mut restoring).await;
    tokio::time::resume();
    assert!(early.is_err());
    assert!(
        exports.is_dir(),
        "the folder went while a save was writing to it"
    );
    gate.notify_one();
    saving.await.unwrap().unwrap();
    restoring.await.unwrap().unwrap();
    assert_eq!(
        shelf
            .lock()
            .unwrap()
            .file(thread, "corra/ses_1/ses_1.json")
            .unwrap(),
        b"saved"
    );
    server.abort();
}

#[tokio::test]
async fn fast_exiting_terminal_flushes_all_output_and_cleans_up_its_entry() {
    let dir = tempfile::tempdir().unwrap();
    let terms = corra_runner::term::Terms::default();
    let (tx, mut rx) = mpsc::unbounded_channel();
    terms
        .open_command(
            "fast-1".into(),
            "sh",
            &["-c", "printf 'FINAL_OUTPUT_MARKER\\n'"],
            dir.path(),
            (80, 24),
            tx,
        )
        .unwrap();

    let mut output = String::new();
    let mut exited = false;
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some((msg, _permit)) = rx.recv().await {
            match msg {
                RunnerMsg::TermOutput { term, data } if term == "fast-1" => {
                    let bytes = STANDARD.decode(data).unwrap();
                    output.push_str(&String::from_utf8_lossy(&bytes));
                }
                RunnerMsg::TermExit { term } if term == "fast-1" => {
                    exited = true;
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("terminal never exited");
    assert!(exited);
    assert!(
        output.contains("FINAL_OUTPUT_MARKER"),
        "final output lost before TermExit: {output:?}"
    );
    assert!(
        terms.is_empty(),
        "fast-exiting terminal leaked its entry in Terms"
    );
}

#[tokio::test]
async fn git_sends_both_scoped_auth_header_and_thread_header_from_env() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hub_url = format!("http://{addr}");

    let captured = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 8192];
        let mut req = Vec::new();
        loop {
            let n = sock.read(&mut buf).await.unwrap();
            if n == 0 {
                break;
            }
            req.extend_from_slice(&buf[..n]);
            if req.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let _ = sock
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        String::from_utf8_lossy(&req).to_string()
    });

    let repo_dir = dir.path().join("r");
    let status = tokio::process::Command::new("git")
        .arg("init")
        .arg("-q")
        .arg(&repo_dir)
        .status()
        .await
        .unwrap();
    assert!(status.success());
    let repos = vec![Repo {
        name: "r".into(),
        github: Some("acme/app".into()),
    }];
    corra_runner::git::ensure_repos(dir.path(), &hub_url, "cg_scoped_tok", &repos).await;

    let tid = new_id();
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C")
        .arg(&repo_dir)
        .arg("ls-remote")
        .arg(format!("{hub_url}/git/acme/app.git"));
    corra_runner::git::thread_header_env(&mut cmd, &hub_url, tid);
    let _ = cmd.output().await.unwrap();

    let raw_req = tokio::time::timeout(Duration::from_secs(5), captured)
        .await
        .expect("git never connected")
        .unwrap();
    let lower = raw_req.to_ascii_lowercase();
    assert!(
        lower.contains("authorization: bearer cg_scoped_tok"),
        "missing scoped git auth header: {raw_req}"
    );
    assert!(
        lower.contains(&format!("x-corra-thread: {tid}")),
        "missing x-corra-thread header: {raw_req}"
    );
}

#[tokio::test]
async fn git_clone_and_push_route_through_runner_proxy_with_live_token_and_thread_header() {
    use std::process::Stdio;
    use std::sync::{Arc, Mutex};
    use tokio::io::AsyncWriteExt;

    let dir = tempfile::tempdir().unwrap();
    let bare = dir.path().join("bare.git");
    let seed = dir.path().join("seed");
    assert!(
        tokio::process::Command::new("git")
            .args(["init", "--bare", "-q"])
            .arg(&bare)
            .status()
            .await
            .unwrap()
            .success()
    );
    assert!(
        tokio::process::Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .arg(&seed)
            .status()
            .await
            .unwrap()
            .success()
    );
    tokio::fs::write(seed.join("hello.txt"), "hi\n")
        .await
        .unwrap();
    assert!(
        tokio::process::Command::new("git")
            .arg("-C")
            .arg(&seed)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "add",
                "hello.txt",
            ])
            .status()
            .await
            .unwrap()
            .success()
    );
    assert!(
        tokio::process::Command::new("git")
            .arg("-C")
            .arg(&seed)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                "init",
            ])
            .status()
            .await
            .unwrap()
            .success()
    );
    assert!(
        tokio::process::Command::new("git")
            .arg("-C")
            .arg(&seed)
            .arg("push")
            .arg("-q")
            .arg(&bare)
            .arg("HEAD:refs/heads/main")
            .status()
            .await
            .unwrap()
            .success()
    );
    assert!(
        tokio::process::Command::new("git")
            .arg("-C")
            .arg(&bare)
            .args(["symbolic-ref", "HEAD", "refs/heads/main"])
            .status()
            .await
            .unwrap()
            .success()
    );

    #[derive(Debug)]
    struct SeenGit {
        rest: String,
        auth: Option<String>,
        thread: Option<String>,
    }

    let seen: Arc<Mutex<Vec<SeenGit>>> = Default::default();
    let seen_srv = seen.clone();
    let bare_srv = bare.clone();
    let hub = axum::Router::new().route(
        "/git/acme/app.git/{*rest}",
        axum::routing::any(
            move |axum::extract::Path(rest): axum::extract::Path<String>,
                  req: axum::extract::Request| {
                let seen_srv = seen_srv.clone();
                let bare_srv = bare_srv.clone();
                async move {
                    let query = req.uri().query().unwrap_or("").to_string();
                    let auth = req
                        .headers()
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    let thread = req
                        .headers()
                        .get("x-corra-thread")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    seen_srv.lock().unwrap().push(SeenGit {
                        rest: rest.clone(),
                        auth,
                        thread,
                    });
                    let body = axum::body::to_bytes(req.into_body(), 16 << 20)
                        .await
                        .unwrap();
                    if rest == "info/refs" {
                        let service = query.strip_prefix("service=").unwrap_or("");
                        let sub = service.strip_prefix("git-").unwrap_or("");
                        let out = tokio::process::Command::new("git")
                            .args([sub, "--stateless-rpc", "--advertise-refs"])
                            .arg(&bare_srv)
                            .output()
                            .await
                            .unwrap();
                        let line = format!("# service={service}\n");
                        let mut resp = format!("{:04x}{line}0000", line.len() + 4).into_bytes();
                        resp.extend_from_slice(&out.stdout);
                        return axum::response::Response::builder()
                            .status(axum::http::StatusCode::OK)
                            .header(
                                "content-type",
                                format!("application/x-{service}-advertisement"),
                            )
                            .body(axum::body::Body::from(resp))
                            .unwrap();
                    }
                    let sub = rest.strip_prefix("git-").unwrap_or("");
                    let mut child = tokio::process::Command::new("git")
                        .args([sub, "--stateless-rpc"])
                        .arg(&bare_srv)
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .spawn()
                        .unwrap();
                    child.stdin.take().unwrap().write_all(&body).await.unwrap();
                    let out = child.wait_with_output().await.unwrap();
                    axum::response::Response::builder()
                        .status(axum::http::StatusCode::OK)
                        .header("content-type", format!("application/x-{rest}-result"))
                        .body(axum::body::Body::from(out.stdout))
                        .unwrap()
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, hub).await;
    });
    let hub_url = format!("http://{hub_addr}");

    let token = corra_runner::git_proxy::Token::new("tok-initial".to_string().into());
    let proxy = corra_runner::git_proxy::GitProxy::start(hub_url.clone(), token.clone())
        .await
        .unwrap();

    let work = dir.path().join("work");
    let repos = vec![Repo {
        name: "app".into(),
        github: Some("acme/app".into()),
    }];
    let problems = corra_runner::git::ensure_repos_with_proxy(
        &work,
        &hub_url,
        "tok-stale-in-config",
        Some(proxy.url()),
        &repos,
    )
    .await;
    assert!(problems.is_empty(), "clone failed: {problems:?}");

    let cloned = work.join("app");
    let origin = tokio::process::Command::new("git")
        .arg("-C")
        .arg(&cloned)
        .args(["remote", "get-url", "origin"])
        .output()
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&origin.stdout).trim(),
        format!("{hub_url}/git/acme/app.git")
    );
    assert_eq!(
        tokio::fs::read_to_string(cloned.join("hello.txt"))
            .await
            .unwrap(),
        "hi\n"
    );

    *token.write().unwrap() = "tok-rotated".into();
    tokio::fs::write(cloned.join("hello.txt"), "updated\n")
        .await
        .unwrap();
    assert!(
        tokio::process::Command::new("git")
            .arg("-C")
            .arg(&cloned)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-am",
                "update",
                "-q",
            ])
            .status()
            .await
            .unwrap()
            .success()
    );

    let tid = new_id();
    let mut push = tokio::process::Command::new("git");
    push.arg("-C")
        .arg(&cloned)
        .args(["push", "-q", "origin", "HEAD:refs/heads/feature"]);
    corra_runner::git::apply_git_env(&mut push, &hub_url, Some(proxy.url()), Some(tid));
    let out = push.output().await.unwrap();
    assert!(
        out.status.success(),
        "push failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let refs = tokio::process::Command::new("git")
        .arg("-C")
        .arg(&bare)
        .args(["rev-parse", "--verify", "refs/heads/feature"])
        .output()
        .await
        .unwrap();
    assert!(refs.status.success());

    let log = seen.lock().unwrap();
    assert!(
        log.iter().any(|r| {
            r.rest == "git-upload-pack" && r.auth.as_deref() == Some("Bearer tok-initial")
        }),
        "clone did not use proxy live token: {log:?}"
    );
    assert!(
        log.iter().any(|r| {
            r.rest == "git-receive-pack"
                && r.auth.as_deref() == Some("Bearer tok-rotated")
                && r.thread.as_deref() == Some(&tid.to_string())
        }),
        "push did not use proxy rotated token + thread header: {log:?}"
    );
}

#[tokio::test]
async fn read_file_streams_only_up_to_max_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let big = dir.path().join("big.txt");
    tokio::fs::write(&big, vec![b'a'; 100_000]).await.unwrap();
    let v = corra_runner::files::handle(
        RunnerRequest::ReadFile {
            path: big.to_string_lossy().into(),
            max_bytes: 128,
        },
        "",
        "",
        "",
    )
    .await
    .unwrap();
    assert_eq!(v["size"].as_u64(), Some(100_000));
    assert_eq!(v["truncated"].as_bool(), Some(true));
    assert_eq!(v["text"].as_str().unwrap().len(), 128);
}

#[tokio::test]
async fn stream_file_uploads_raw_file_and_zipped_folder() {
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("bundle");
    tokio::fs::create_dir_all(folder.join("nested"))
        .await
        .unwrap();
    let file_bytes: Vec<u8> = (0..(5 << 20)).map(|i| (i % 199) as u8).collect();
    let file_path = folder.join("large.bin");
    tokio::fs::write(&file_path, &file_bytes).await.unwrap();
    tokio::fs::write(folder.join("nested/note.txt"), "hello zip\n")
        .await
        .unwrap();

    #[derive(Clone, Default)]
    struct Got {
        filename: String,
        content_type: String,
        body: Vec<u8>,
    }
    let received: Arc<Mutex<std::collections::HashMap<String, Got>>> = Default::default();
    let notify = Arc::new(tokio::sync::Notify::new());
    let rec_srv = received.clone();
    let not_srv = notify.clone();
    let app = axum::Router::new()
        .route(
            "/runner/download/{transfer}",
            axum::routing::put(
                move |axum::extract::Path(transfer): axum::extract::Path<String>,
                      headers: axum::http::HeaderMap,
                      body: axum::body::Body| {
                    let rec_srv = rec_srv.clone();
                    let not_srv = not_srv.clone();
                    async move {
                        let filename = headers
                            .get("x-corra-filename")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        let content_type = headers
                            .get("content-type")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        let bytes = axum::body::to_bytes(body, 64 << 20).await.unwrap().to_vec();
                        rec_srv.lock().unwrap().insert(
                            transfer,
                            Got {
                                filename,
                                content_type,
                                body: bytes,
                            },
                        );
                        not_srv.notify_waiters();
                        axum::http::StatusCode::NO_CONTENT
                    }
                },
            ),
        )
        .layer(axum::extract::DefaultBodyLimit::disable());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hub_url = format!("http://{addr}");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    corra_runner::files::handle(
        RunnerRequest::StreamFile {
            transfer: "t-file".into(),
            path: file_path.to_string_lossy().into(),
        },
        &hub_url,
        "tok",
        "tok",
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if received.lock().unwrap().contains_key("t-file") {
                break;
            }
            notify.notified().await;
        }
    })
    .await
    .unwrap();
    let got_file = received.lock().unwrap().remove("t-file").unwrap();
    assert_eq!(got_file.filename, "large.bin");
    assert_eq!(got_file.body, file_bytes);

    corra_runner::files::handle(
        RunnerRequest::StreamFile {
            transfer: "t-dir".into(),
            path: folder.to_string_lossy().into(),
        },
        &hub_url,
        "tok",
        "tok",
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if received.lock().unwrap().contains_key("t-dir") {
                break;
            }
            notify.notified().await;
        }
    })
    .await
    .unwrap();
    let got_zip = received.lock().unwrap().remove("t-dir").unwrap();
    assert_eq!(got_zip.filename, "bundle.zip");
    assert_eq!(got_zip.content_type, "application/zip");
    let zip_path = dir.path().join("bundle.zip");
    tokio::fs::write(&zip_path, &got_zip.body).await.unwrap();
    let out = tokio::process::Command::new("python3")
        .arg("-c")
        .arg(concat!(
            "import sys, zipfile\n",
            "with zipfile.ZipFile(sys.argv[1]) as z:\n",
            "    assert z.testzip() is None\n",
            "    assert z.read('nested/note.txt') == b'hello zip\\n'\n",
            "    assert len(z.read('large.bin')) == 5 * 1024 * 1024\n",
        ))
        .arg(&zip_path)
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "zip check failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test]
async fn stream_file_refuses_non_regular_files() {
    let err = corra_runner::files::handle(
        RunnerRequest::StreamFile {
            transfer: "t-device".into(),
            path: "/dev/null".into(),
        },
        "http://127.0.0.1:1",
        "tok",
        "tok",
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("regular file"), "{err}");
}

#[tokio::test]
async fn receive_upload_saves_outside_repos_and_sanitizes_filename() {
    let mut env = crate::EnvGuard::lock().await;
    let home = tempfile::tempdir().unwrap();
    env.set("HOME", home.path());
    env.set("XDG_DATA_HOME", home.path().join(".local/share"));
    let payload: Vec<u8> = (0..131_072).map(|i| (i % 197) as u8).collect();
    let payload_srv = payload.clone();
    let app = axum::Router::new().route(
        "/runner/upload/{transfer}",
        axum::routing::get(move || {
            let body = payload_srv.clone();
            async move { body }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hub_url = format!("http://{addr}");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tid = new_id();
    let saved = corra_runner::files::handle(
        RunnerRequest::ReceiveUpload {
            transfer: "up-1".into(),
            thread: tid,
            name: "../../etc/..report.csv".into(),
        },
        &hub_url,
        "tok",
        "tok",
    )
    .await
    .unwrap();
    assert_eq!(saved["name"].as_str(), Some("report.csv"));
    assert_eq!(saved["size"].as_u64(), Some(payload.len() as u64));
    let dest = std::path::PathBuf::from(saved["path"].as_str().unwrap());
    assert!(dest.starts_with(corra_runner::files::upload_dir(tid)));
    assert_eq!(tokio::fs::read(&dest).await.unwrap(), payload);
    let _ = tokio::fs::remove_dir_all(corra_runner::files::upload_dir(tid)).await;
}

#[tokio::test]
async fn sync_protects_sqlite_db_from_stale_wal_and_shm_on_restore() {
    let shelf: ShelfRef = Default::default();
    let tid = new_id();
    let (url, server) = fake_hub(shelf.clone(), None).await;
    let sync = corra_runner::sync::Syncer::new(
        &url,
        "tok",
        corra_host::Transfers::for_host(corra_host::Host::read()),
    );
    let dir = tempfile::tempdir().unwrap();
    let conv = dir.path().join("conversations");
    tokio::fs::create_dir_all(&conv).await.unwrap();
    let db = conv.join("s1.db");
    let wal = conv.join("s1.db-wal");
    let shm = conv.join("s1.db-shm");
    tokio::fs::write(&db, b"db-v1").await.unwrap();
    tokio::fs::write(&wal, b"wal-v1").await.unwrap();
    tokio::fs::write(&shm, b"shm-v1").await.unwrap();

    sync.upload(
        AgentKind::Claude,
        tid,
        dir.path(),
        vec![db.clone(), wal.clone(), shm.clone()],
    )
    .await
    .unwrap();
    assert!(
        shelf
            .lock()
            .unwrap()
            .file(tid, "conversations/s1.db-shm")
            .is_none()
    );
    assert_eq!(
        shelf
            .lock()
            .unwrap()
            .file(tid, "conversations/s1.db-wal")
            .unwrap(),
        b"wal-v1"
    );

    {
        let mut shelf = shelf.lock().unwrap();
        let wal = shelf.files[&(tid.to_string(), "conversations/s1.db-wal".into())].clone();
        shelf.files.insert(
            (tid.to_string(), "conversations/s1.db-shm".into()),
            files::SessionFile {
                path: "conversations/s1.db-shm".into(),
                ..wal
            },
        );
    }

    tokio::fs::write(&db, b"db-v2-checkpointed").await.unwrap();
    tokio::fs::remove_file(&wal).await.unwrap();
    tokio::fs::remove_file(&shm).await.unwrap();

    assert_eq!(
        sync.restore(AgentKind::Claude, tid, dir.path())
            .await
            .unwrap(),
        0
    );
    assert_eq!(tokio::fs::read(&db).await.unwrap(), b"db-v2-checkpointed");
    assert!(!tokio::fs::try_exists(&wal).await.unwrap());
    assert!(!tokio::fs::try_exists(&shm).await.unwrap());

    sync.upload(AgentKind::Claude, tid, dir.path(), vec![db.clone()])
        .await
        .unwrap();
    assert_eq!(
        shelf
            .lock()
            .unwrap()
            .file(tid, "conversations/s1.db-wal")
            .unwrap(),
        b""
    );

    let fresh = tempfile::tempdir().unwrap();
    assert_eq!(
        sync.restore(AgentKind::Claude, tid, fresh.path())
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        tokio::fs::read(fresh.path().join("conversations/s1.db"))
            .await
            .unwrap(),
        b"db-v2-checkpointed"
    );
    assert!(
        !tokio::fs::try_exists(fresh.path().join("conversations/s1.db-wal"))
            .await
            .unwrap()
    );
    assert!(
        !tokio::fs::try_exists(fresh.path().join("conversations/s1.db-shm"))
            .await
            .unwrap()
    );

    server.abort();
}
