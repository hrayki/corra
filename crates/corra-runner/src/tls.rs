use std::sync::Arc;
use std::time::Duration;

use rustls::{ClientConfig, RootCertStore};

pub fn hub_tls_config(alpn: &[&[u8]]) -> ClientConfig {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("tls versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    cfg
}

#[allow(clippy::disallowed_methods)]
pub fn hub_http_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().tls_backend_preconfigured(hub_tls_config(&[b"http/1.1"]))
}

pub fn hub_http_client(timeout: Option<Duration>) -> reqwest::Client {
    let mut b = hub_http_builder();
    if let Some(t) = timeout {
        b = b.timeout(t);
    }
    b.build().expect("hub http client")
}

#[allow(clippy::disallowed_methods)]
pub fn third_party_http_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
}

pub fn hub_ws_connector() -> tokio_tungstenite::Connector {
    tokio_tungstenite::Connector::Rustls(Arc::new(hub_tls_config(&[])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hub_is_offered_post_quantum_key_exchange_first() {
        let cfg = hub_tls_config(&[]);
        assert_eq!(
            cfg.crypto_provider().kx_groups.first().map(|g| g.name()),
            Some(rustls::NamedGroup::X25519MLKEM768)
        );
    }
}
