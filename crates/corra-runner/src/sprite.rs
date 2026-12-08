use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, bail};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const SOCKET: &str = "/.sprite/api.sock";
const TASK: &str = "corra-runner";
const EXPIRE: &str = "3m";
const EVERY: Duration = Duration::from_secs(60);

pub async fn hold_task(socket: &Path, name: &str, expire: &str) -> Result<()> {
    let body = serde_json::json!({ "expire": expire }).to_string();
    let request = format!(
        "PUT /v1/tasks/{name} HTTP/1.1\r\nHost: sprite\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut s = tokio::net::UnixStream::connect(socket).await?;
    s.write_all(request.as_bytes()).await?;
    let mut answer = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut answer)).await??;
    let answer = String::from_utf8_lossy(&answer);
    let status = answer
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    if !(200..300).contains(&status) {
        bail!(
            "the sprite answered {}",
            answer.lines().next().unwrap_or("nothing")
        );
    }
    Ok(())
}

pub fn keep_awake() {
    let socket = PathBuf::from(SOCKET);
    if !socket.exists() {
        return;
    }
    tokio::spawn(async move {
        loop {
            if let Err(e) = hold_task(&socket, TASK, EXPIRE).await {
                tracing::warn!("couldn't keep the sprite awake: {e:#}");
            }
            tokio::time::sleep(EVERY).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    async fn answer_once(listener: UnixListener, reply: &'static str) -> String {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 1024];
        loop {
            let n = s.read(&mut buf).await.unwrap();
            got.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&got).to_string();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let len: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("Content-Length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                if body.len() >= len {
                    break;
                }
            }
        }
        s.write_all(reply.as_bytes()).await.unwrap();
        String::from_utf8(got).unwrap()
    }

    #[tokio::test]
    async fn holds_a_task_through_the_sprite_socket() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("api.sock");
        let server = tokio::spawn(answer_once(
            UnixListener::bind(&path).unwrap(),
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
        ));
        hold_task(&path, "corra-runner", "3m").await.unwrap();
        let req = server.await.unwrap();
        let (head, body) = req.split_once("\r\n\r\n").unwrap();
        assert!(
            head.starts_with("PUT /v1/tasks/corra-runner HTTP/1.1\r\n"),
            "{head}"
        );
        assert!(head.contains("\r\nHost: sprite\r\n"), "{head}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(body).unwrap(),
            serde_json::json!({ "expire": "3m" })
        );
    }

    #[tokio::test]
    async fn a_refused_task_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("api.sock");
        let server = tokio::spawn(answer_once(
            UnixListener::bind(&path).unwrap(),
            "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n",
        ));
        let e = hold_task(&path, "corra-runner", "2h").await.unwrap_err();
        server.await.unwrap();
        assert!(e.to_string().contains("400 Bad Request"), "{e}");
    }
}
