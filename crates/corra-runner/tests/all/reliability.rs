use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use corra_proto::runner::{RunnerMsg, RunnerRequest};
use corra_proto::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

type StoreMap = Arc<Mutex<HashMap<(String, String), Vec<u8>>>>;
type PutLog = Arc<Mutex<Vec<(String, String, u64, bool)>>>;

#[tokio::test]
async fn sync_replaces_mutable_same_size_files_and_appends_jsonl_without_blocking_other_threads() {
    let store: StoreMap = Default::default();
    let put_log: PutLog = Default::default();
    let slow_started = Arc::new(tokio::sync::Notify::new());
    let release_slow = Arc::new(tokio::sync::Notify::new());

    let t_slow = new_id();
    let t_fast = new_id();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = {
        let store = store.clone();
        let put_log = put_log.clone();
        let slow_started = slow_started.clone();
        let release_slow = release_slow.clone();
        let slow_id = t_slow.to_string();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let store = store.clone();
                let put_log = put_log.clone();
                let slow_started = slow_started.clone();
                let release_slow = release_slow.clone();
                let slow_id = slow_id.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 64 * 1024];
                    let mut got = Vec::new();
                    let header_end = loop {
                        let n = sock.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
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
                    let body = got[header_end..header_end + content_len].to_vec();
                    let first = head.lines().next().unwrap_or("");
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let target = parts.next().unwrap_or("");
                    let (path, query) = target.split_once('?').unwrap_or((target, ""));
                    let params: HashMap<&str, &str> = query
                        .split('&')
                        .filter_map(|kv| kv.split_once('='))
                        .collect();

                    if method == "GET" && path.starts_with("/runner/files/") {
                        let tid = path.trim_start_matches("/runner/files/");
                        let list: Vec<serde_json::Value> = store
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|((t, _), _)| t == tid)
                            .map(|((_, p), b)| serde_json::json!({ "path": p, "size": b.len() }))
                            .collect();
                        let resp_body = serde_json::to_vec(&list).unwrap();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            resp_body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        let _ = sock.write_all(&resp_body).await;
                    } else if method == "PUT" && path.starts_with("/runner/file/") {
                        let tid = path.trim_start_matches("/runner/file/").to_string();
                        let rel = params.get("path").copied().unwrap_or("").to_string();
                        let offset: u64 = params
                            .get("offset")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0);
                        let replace = params.get("replace").copied() == Some("true");
                        if tid == slow_id && rel == "slow.db" {
                            slow_started.notify_one();
                            release_slow.notified().await;
                        }
                        put_log
                            .lock()
                            .unwrap()
                            .push((tid.clone(), rel.clone(), offset, replace));
                        {
                            let mut st = store.lock().unwrap();
                            let entry = st.entry((tid, rel)).or_default();
                            if replace {
                                *entry = body;
                            } else {
                                entry.extend_from_slice(&body);
                            }
                        }
                        let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if method == "GET" && path.starts_with("/runner/file/") {
                        let tid = path.trim_start_matches("/runner/file/").to_string();
                        let rel = params.get("path").copied().unwrap_or("").to_string();
                        let data = store.lock().unwrap().get(&(tid, rel)).cloned();
                        if let Some(data) = data {
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                data.len()
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                            let _ = sock.write_all(&data).await;
                        } else {
                            let _ = sock
                                .write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                )
                                .await;
                        }
                    } else if sock
                        .write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await
                        .is_err()
                    {
                        eprintln!("the runner hung up before the 404");
                    }
                });
            }
        })
    };

    let sync = corra_runner::sync::Syncer::new(&format!("http://{addr}"), "tok");
    let dir = tempfile::tempdir().unwrap();
    let db_file = dir.path().join("state.db");
    let log_file = dir.path().join("session.jsonl");
    tokio::fs::write(&db_file, b"AAAA1111").await.unwrap();
    tokio::fs::write(&log_file, b"line1\n").await.unwrap();

    sync.upload(t_fast, dir.path(), vec![db_file.clone(), log_file.clone()])
        .await
        .unwrap();
    assert_eq!(
        store
            .lock()
            .unwrap()
            .get(&(t_fast.to_string(), "state.db".into()))
            .unwrap(),
        b"AAAA1111"
    );

    // Mutate state.db in place with the EXACT SAME byte size (SQLite page overwrite!)
    tokio::fs::write(&db_file, b"BBBB2222").await.unwrap();
    // Append to .jsonl
    tokio::fs::write(&log_file, b"line1\nline2\n")
        .await
        .unwrap();
    sync.upload(t_fast, dir.path(), vec![db_file.clone(), log_file.clone()])
        .await
        .unwrap();

    assert_eq!(
        store
            .lock()
            .unwrap()
            .get(&(t_fast.to_string(), "state.db".into()))
            .unwrap(),
        b"BBBB2222",
        "in-place same-size mutable file edit was skipped or corrupted"
    );
    assert_eq!(
        store
            .lock()
            .unwrap()
            .get(&(t_fast.to_string(), "session.jsonl".into()))
            .unwrap(),
        b"line1\nline2\n"
    );
    {
        let log = put_log.lock().unwrap();
        let db_puts: Vec<_> = log.iter().filter(|(_, p, _, _)| p == "state.db").collect();
        assert_eq!(db_puts.len(), 2);
        assert!(
            db_puts
                .iter()
                .all(|(_, _, offset, replace)| *offset == 0 && *replace)
        );
        let jsonl_puts: Vec<_> = log
            .iter()
            .filter(|(_, p, _, _)| p == "session.jsonl")
            .collect();
        assert_eq!(jsonl_puts.len(), 2);
        assert_eq!(jsonl_puts[1].2, 6);
        assert!(!jsonl_puts[1].3);
    }

    // Uploading again without changing state.db should be a no-op (hash matched)
    sync.upload(t_fast, dir.path(), vec![db_file.clone()])
        .await
        .unwrap();
    assert_eq!(
        put_log
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p, _, _)| p == "state.db")
            .count(),
        2
    );

    // Restore: force_mutable=false preserves existing mutable file, force_mutable=true overwrites it
    tokio::fs::write(&db_file, b"STALE000").await.unwrap();
    assert_eq!(sync.restore(t_fast, dir.path(), false).await.unwrap(), 0);
    assert_eq!(tokio::fs::read(&db_file).await.unwrap(), b"STALE000");
    assert_eq!(sync.restore(t_fast, dir.path(), true).await.unwrap(), 1);
    assert_eq!(tokio::fs::read(&db_file).await.unwrap(), b"BBBB2222");

    // Concurrency: slow upload on t_slow MUST NOT block upload on t_fast!
    let slow_file = dir.path().join("slow.db");
    let fast2 = dir.path().join("other.db");
    tokio::fs::write(&slow_file, b"slow").await.unwrap();
    tokio::fs::write(&fast2, b"fast").await.unwrap();
    let sync2 = sync.clone();
    let dir_path = dir.path().to_path_buf();
    let slow_task =
        tokio::spawn(async move { sync2.upload(t_slow, &dir_path, vec![slow_file]).await });
    slow_started.notified().await;
    tokio::time::timeout(
        Duration::from_secs(2),
        sync.upload(t_fast, dir.path(), vec![fast2]),
    )
    .await
    .expect("upload on t_fast was blocked by t_slow")
    .unwrap();
    release_slow.notify_one();
    slow_task.await.unwrap().unwrap();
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

    // Init a local git repo and configure the scoped git token via ensure_repos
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
        None,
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
        None,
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
        None,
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
async fn receive_upload_saves_outside_repos_and_sanitizes_filename() {
    let _env = crate::EnvGuard::lock().await;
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
        None,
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
    let store: StoreMap = Default::default();
    let tid = new_id();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = {
        let store = store.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let store = store.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 64 * 1024];
                    let mut got = Vec::new();
                    let header_end = loop {
                        let n = sock.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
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
                    let body = got[header_end..header_end + content_len].to_vec();
                    let first = head.lines().next().unwrap_or("");
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let target = parts.next().unwrap_or("");
                    let (path, query) = target.split_once('?').unwrap_or((target, ""));
                    let params: HashMap<&str, &str> = query
                        .split('&')
                        .filter_map(|kv| kv.split_once('='))
                        .collect();

                    if method == "GET" && path.starts_with("/runner/files/") {
                        let id = path.trim_start_matches("/runner/files/");
                        let list: Vec<serde_json::Value> = store
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|((t, _), _)| t == id)
                            .map(|((_, p), b)| serde_json::json!({ "path": p, "size": b.len() }))
                            .collect();
                        let resp_body = serde_json::to_vec(&list).unwrap();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            resp_body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        let _ = sock.write_all(&resp_body).await;
                    } else if method == "PUT" && path.starts_with("/runner/file/") {
                        let id = path.trim_start_matches("/runner/file/").to_string();
                        let rel = params
                            .get("path")
                            .copied()
                            .unwrap_or("")
                            .replace("%2F", "/")
                            .replace("%2f", "/");
                        let replace = params.get("replace").copied() == Some("true");
                        {
                            let mut st = store.lock().unwrap();
                            let entry = st.entry((id, rel)).or_default();
                            if replace {
                                *entry = body;
                            } else {
                                entry.extend_from_slice(&body);
                            }
                        }
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                            )
                            .await;
                    } else if method == "GET" && path.starts_with("/runner/file/") {
                        let id = path.trim_start_matches("/runner/file/").to_string();
                        let rel = params
                            .get("path")
                            .copied()
                            .unwrap_or("")
                            .replace("%2F", "/")
                            .replace("%2f", "/");
                        let data = store.lock().unwrap().get(&(id, rel)).cloned();
                        if let Some(data) = data {
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                data.len()
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                            let _ = sock.write_all(&data).await;
                        } else {
                            let _ = sock
                                .write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                )
                                .await;
                        }
                    } else if sock
                        .write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await
                        .is_err()
                    {
                        eprintln!("the runner hung up before the 404");
                    }
                });
            }
        })
    };

    let sync = corra_runner::sync::Syncer::new(&format!("http://{addr}"), "tok");
    let dir = tempfile::tempdir().unwrap();
    let conv = dir.path().join("conversations");
    tokio::fs::create_dir_all(&conv).await.unwrap();
    let db = conv.join("s1.db");
    let wal = conv.join("s1.db-wal");
    let shm = conv.join("s1.db-shm");
    tokio::fs::write(&db, b"db-v1").await.unwrap();
    tokio::fs::write(&wal, b"wal-v1").await.unwrap();
    tokio::fs::write(&shm, b"shm-v1").await.unwrap();

    sync.upload(tid, dir.path(), vec![db.clone(), wal.clone(), shm.clone()])
        .await
        .unwrap();
    assert!(
        !store
            .lock()
            .unwrap()
            .contains_key(&(tid.to_string(), "conversations/s1.db-shm".into()))
    );
    assert_eq!(
        store
            .lock()
            .unwrap()
            .get(&(tid.to_string(), "conversations/s1.db-wal".into()))
            .unwrap(),
        b"wal-v1"
    );

    store.lock().unwrap().insert(
        (tid.to_string(), "conversations/s1.db-shm".into()),
        b"legacy-shm".to_vec(),
    );

    tokio::fs::write(&db, b"db-v2-checkpointed").await.unwrap();
    tokio::fs::remove_file(&wal).await.unwrap();
    tokio::fs::remove_file(&shm).await.unwrap();

    assert_eq!(sync.restore(tid, dir.path(), false).await.unwrap(), 0);
    assert_eq!(tokio::fs::read(&db).await.unwrap(), b"db-v2-checkpointed");
    assert!(!tokio::fs::try_exists(&wal).await.unwrap());
    assert!(!tokio::fs::try_exists(&shm).await.unwrap());

    sync.upload(tid, dir.path(), vec![db.clone()])
        .await
        .unwrap();
    assert_eq!(
        store
            .lock()
            .unwrap()
            .get(&(tid.to_string(), "conversations/s1.db-wal".into()))
            .unwrap(),
        b""
    );

    let fresh = tempfile::tempdir().unwrap();
    assert_eq!(sync.restore(tid, fresh.path(), false).await.unwrap(), 1);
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
