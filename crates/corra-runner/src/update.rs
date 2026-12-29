use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use corra_sign::release::{Policy, sha256_hex};

pub fn own_build() -> Option<String> {
    static BUILD: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    BUILD
        .get_or_init(|| {
            let exe = std::env::current_exe().ok()?;
            Some(sha256_hex(&std::fs::read(exe).ok()?))
        })
        .clone()
}

fn signed_marker_path() -> PathBuf {
    crate::files::home().join(".corra/runner-signed")
}

async fn get_optional(client: &reqwest::Client, url: &str, token: &str) -> Result<Option<Vec<u8>>> {
    let resp = client
        .get(url)
        .bearer_auth(token)
        .timeout(Duration::from_secs(30))
        .send()
        .await?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        bail!("{url} answered {}", resp.status());
    }
    Ok(Some(resp.bytes().await?.to_vec()))
}

async fn fetch_verified(
    hub: &str,
    token: &str,
    want: &str,
    policy: &Policy,
    marker: &Path,
) -> Result<Vec<u8>> {
    let base = hub.trim_end_matches('/');
    let client = crate::tls::hub_http_client(Some(Duration::from_secs(300)));
    let bytes = client
        .get(format!("{base}/dist/runner"))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?
        .to_vec();
    if sha256_hex(&bytes) != want {
        bail!("the downloaded runner isn't the one the hub announced");
    }
    let sums = get_optional(&client, &format!("{base}/dist/runner/sums"), token).await?;
    let sig = get_optional(&client, &format!("{base}/dist/runner/sig"), token).await?;
    let signed = match (&sums, &sig) {
        (Some(sums), _) => policy.verify(sums, sig.as_deref(), &[("corra-runner", &bytes)]),
        (None, Some(_)) => Err(anyhow::anyhow!(
            "the hub sent a signature without the SHA256SUMS it signs"
        )),
        (None, None) => policy.verify(b"", None, &[]),
    }
    .context("the hub's runner update didn't check out")?;
    if signed {
        if let Some(parent) = marker.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(marker, b"1\n")
            .await
            .context("couldn't record that this hub signs its runner updates")?;
    }
    Ok(bytes)
}

pub async fn fetch(hub: &str, token: &str, want: &str) -> Result<PathBuf> {
    let exe = std::env::current_exe().context("finding this runner")?;
    let marker = signed_marker_path();
    let policy = Policy::from_env()?.latched(marker.exists());
    let bytes = fetch_verified(hub, token, want, &policy, &marker).await?;
    let next = exe.with_extension("next");
    if let Err(e) = put_and_try(&next, &bytes, Duration::from_secs(15)).await {
        if let Err(left) = tokio::fs::remove_file(&next).await {
            tracing::warn!("couldn't delete {}: {left}", next.display());
        }
        return Err(e);
    }
    Ok(next)
}

async fn put_and_try(next: &Path, bytes: &[u8], within: Duration) -> Result<()> {
    tokio::fs::write(next, bytes).await?;
    tokio::fs::set_permissions(next, std::os::unix::fs::PermissionsExt::from_mode(0o755)).await?;
    let answer = tokio::process::Command::new(next)
        .arg("--version")
        .kill_on_drop(true)
        .output();
    let ran = tokio::time::timeout(within, answer)
        .await
        .context("the new runner didn't answer")??;
    if !ran.status.success() {
        bail!("the new runner doesn't run on this machine");
    }
    Ok(())
}

pub fn switch(next: PathBuf) -> anyhow::Error {
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => return e.into(),
    };
    if let Err(e) = std::fs::rename(&next, &exe) {
        return anyhow::anyhow!("couldn't replace {}: {e}", exe.display());
    }
    tracing::info!("restarting into the hub's newer runner");
    std::process::Command::new(&exe)
        .args(std::env::args_os().skip(1))
        .exec()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::get;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct DistState {
        runner: Vec<u8>,
        sums: Option<Vec<u8>>,
        sig: Option<Vec<u8>>,
    }

    async fn start_dist(state: Arc<Mutex<DistState>>) -> String {
        let s1 = state.clone();
        let s2 = state.clone();
        let s3 = state;
        let app = Router::new()
            .route(
                "/dist/runner",
                get(move || {
                    let body = s1.lock().unwrap().runner.clone();
                    async move { body }
                }),
            )
            .route(
                "/dist/runner/sums",
                get(move || {
                    let body = s2.lock().unwrap().sums.clone();
                    async move {
                        match body {
                            Some(b) => (StatusCode::OK, b).into_response(),
                            None => StatusCode::NOT_FOUND.into_response(),
                        }
                    }
                }),
            )
            .route(
                "/dist/runner/sig",
                get(move || {
                    let body = s3.lock().unwrap().sig.clone();
                    async move {
                        match body {
                            Some(b) => (StatusCode::OK, b).into_response(),
                            None => StatusCode::NOT_FOUND.into_response(),
                        }
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn signed_runner_update_verifies_latches_and_refuses_tampering_or_downgrade() {
        let keys = corra_sign::generate().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("runner-signed");
        let bin = b"#!/bin/sh\necho runner-v1\n".to_vec();
        let hash = sha256_hex(&bin);
        let adopt = Policy::new(keys.public.clone(), false);
        let latched = Policy::new(keys.public.clone(), true);
        let sums = format!("{hash}  corra-runner\n").into_bytes();
        let sig = corra_sign::sign(&sums, &keys.mldsa87_pkcs8_b64, &keys.p384_pkcs8_b64).unwrap();

        let state = Arc::new(Mutex::new(DistState {
            runner: bin.clone(),
            sums: Some(sums.clone()),
            sig: Some(sig.clone()),
        }));
        let hub = start_dist(state.clone()).await;

        let got = fetch_verified(&hub, "tok", &hash, &adopt, &marker)
            .await
            .unwrap();
        assert_eq!(got, bin);
        assert!(marker.exists());

        let blocked = dir.path().join("not-a-folder");
        std::fs::write(&blocked, b"").unwrap();
        assert!(
            fetch_verified(&hub, "tok", &hash, &adopt, &blocked.join("runner-signed"))
                .await
                .is_err()
        );

        {
            let mut st = state.lock().unwrap();
            st.sums = None;
            st.sig = None;
        }
        assert!(
            fetch_verified(&hub, "tok", &hash, &latched, &marker)
                .await
                .is_err()
        );

        {
            let mut st = state.lock().unwrap();
            st.sig =
                Some(corra_sign::sign(b"", &keys.mldsa87_pkcs8_b64, &keys.p384_pkcs8_b64).unwrap());
        }
        assert!(
            fetch_verified(&hub, "tok", &hash, &adopt, &marker)
                .await
                .is_err()
        );

        let mut bad_sig = sig.clone();
        let mid = bad_sig.len() / 2;
        bad_sig[mid] ^= 0x01;
        {
            let mut st = state.lock().unwrap();
            st.sums = Some(sums);
            st.sig = Some(bad_sig);
        }
        assert!(
            fetch_verified(&hub, "tok", &hash, &latched, &marker)
                .await
                .is_err()
        );
    }
}
