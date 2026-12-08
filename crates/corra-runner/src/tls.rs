use std::sync::Arc;
use std::time::Duration;

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::{ClientConfig, DigitallySignedStruct, Error, RootCertStore, SignatureScheme};
use rustls_pki_types::{CertificateDer, ServerName, TrustAnchor, UnixTime};

const EC_P256_ALG_ID: &[u8] = &[
    0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48,
    0xce, 0x3d, 0x03, 0x01, 0x07,
];

pub fn is_p256_spki(spki_body: &[u8]) -> bool {
    spki_body.starts_with(EC_P256_ALG_ID)
}

pub fn cert_is_p256_ca(cert: &CertificateDer<'_>) -> bool {
    match webpki::anchor_from_trusted_cert(cert) {
        Ok(anchor) => is_p256_spki(anchor.subject_public_key_info.as_ref()),
        Err(_) => true,
    }
}

pub fn root_store_from<'a>(anchors: impl IntoIterator<Item = TrustAnchor<'a>>) -> RootCertStore {
    let mut store = RootCertStore::empty();
    store.extend(
        anchors
            .into_iter()
            .filter(|a| !is_p256_spki(a.subject_public_key_info.as_ref()))
            .map(|a| a.to_owned()),
    );
    store
}

pub fn filtered_roots() -> RootCertStore {
    root_store_from(webpki_roots::TLS_SERVER_ROOTS.iter().cloned())
}

#[derive(Debug)]
struct NoP256CaVerifier {
    inner: Arc<WebPkiServerVerifier>,
}

impl NoP256CaVerifier {
    fn new(roots: RootCertStore) -> Self {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
            .build()
            .expect("webpki verifier");
        Self { inner }
    }
}

impl ServerCertVerifier for NoP256CaVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let allowed: Vec<CertificateDer<'_>> = intermediates
            .iter()
            .filter(|cert| !cert_is_p256_ca(cert))
            .cloned()
            .collect();
        self.inner
            .verify_server_cert(end_entity, &allowed, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

pub fn hub_tls_config(alpn: &[&[u8]]) -> ClientConfig {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Arc::new(NoP256CaVerifier::new(filtered_roots()));
    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("tls versions")
        .dangerous()
        .with_custom_certificate_verifier(verifier)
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
    use aws_lc_rs::rand::SystemRandom;
    use aws_lc_rs::signature::{
        ECDSA_P256_SHA256_ASN1_SIGNING, ECDSA_P384_SHA384_ASN1_SIGNING, EcdsaKeyPair,
        EcdsaSigningAlgorithm, KeyPair,
    };

    const OID_EC_PUBLIC_KEY: &[u8] = &[0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
    const OID_P256: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
    const OID_P384: &[u8] = &[0x06, 0x05, 0x2b, 0x81, 0x04, 0x00, 0x22];
    const OID_ECDSA_SHA256: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
    const OID_ECDSA_SHA384: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
    const OID_CN: &[u8] = &[0x06, 0x03, 0x55, 0x04, 0x03];
    const OID_BASIC_CONSTRAINTS: &[u8] = &[0x06, 0x03, 0x55, 0x1d, 0x13];
    const OID_KEY_USAGE: &[u8] = &[0x06, 0x03, 0x55, 0x1d, 0x0f];
    const OID_SAN: &[u8] = &[0x06, 0x03, 0x55, 0x1d, 0x11];
    const OID_EXT_KEY_USAGE: &[u8] = &[0x06, 0x03, 0x55, 0x1d, 0x25];
    const OID_SERVER_AUTH: &[u8] = &[0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];

    #[derive(Clone, Copy)]
    enum Curve {
        P256,
        P384,
    }

    impl Curve {
        fn signing_alg(self) -> &'static EcdsaSigningAlgorithm {
            match self {
                Curve::P256 => &ECDSA_P256_SHA256_ASN1_SIGNING,
                Curve::P384 => &ECDSA_P384_SHA384_ASN1_SIGNING,
            }
        }

        fn curve_oid(self) -> &'static [u8] {
            match self {
                Curve::P256 => OID_P256,
                Curve::P384 => OID_P384,
            }
        }

        fn sig_oid(self) -> &'static [u8] {
            match self {
                Curve::P256 => OID_ECDSA_SHA256,
                Curve::P384 => OID_ECDSA_SHA384,
            }
        }
    }

    fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if body.len() < 128 {
            out.push(body.len() as u8);
        } else if body.len() < 256 {
            out.push(0x81);
            out.push(body.len() as u8);
        } else {
            out.push(0x82);
            out.push((body.len() >> 8) as u8);
            out.push((body.len() & 0xff) as u8);
        }
        out.extend_from_slice(body);
        out
    }

    fn der_seq(parts: &[&[u8]]) -> Vec<u8> {
        let mut body = Vec::new();
        for p in parts {
            body.extend_from_slice(p);
        }
        der_tlv(0x30, &body)
    }

    fn der_bit_string(bytes: &[u8]) -> Vec<u8> {
        let mut body = Vec::with_capacity(bytes.len() + 1);
        body.push(0);
        body.extend_from_slice(bytes);
        der_tlv(0x03, &body)
    }

    fn der_name(cn: &str) -> Vec<u8> {
        let atv = der_seq(&[OID_CN, &der_tlv(0x0c, cn.as_bytes())]);
        let rdn = der_tlv(0x31, &atv);
        der_seq(&[&rdn])
    }

    fn der_ext(oid: &[u8], critical: bool, value: &[u8]) -> Vec<u8> {
        let oct = der_tlv(0x04, value);
        if critical {
            der_seq(&[oid, &[0x01, 0x01, 0xff], &oct])
        } else {
            der_seq(&[oid, &oct])
        }
    }

    struct CertKey {
        curve: Curve,
        pair: EcdsaKeyPair,
        cn: String,
    }

    impl CertKey {
        fn generate(curve: Curve, cn: &str) -> Self {
            let rng = SystemRandom::new();
            let pkcs8 = EcdsaKeyPair::generate_pkcs8(curve.signing_alg(), &rng).unwrap();
            let pair = EcdsaKeyPair::from_pkcs8(curve.signing_alg(), pkcs8.as_ref()).unwrap();
            Self {
                curve,
                pair,
                cn: cn.to_string(),
            }
        }
    }

    fn make_cert(
        subject: &CertKey,
        issuer: &CertKey,
        serial: u8,
        is_ca: bool,
        san_dns: Option<&str>,
    ) -> CertificateDer<'static> {
        let rng = SystemRandom::new();
        let version = der_tlv(0xa0, &[0x02, 0x01, 0x02]);
        let serial_der = der_tlv(0x02, &[serial]);
        let sig_alg = der_seq(&[issuer.curve.sig_oid()]);
        let issuer_der = der_name(&issuer.cn);
        let validity = der_seq(&[
            &der_tlv(0x17, b"260101000000Z"),
            &der_tlv(0x17, b"350101000000Z"),
        ]);
        let subject_der = der_name(&subject.cn);
        let spki_alg = der_seq(&[OID_EC_PUBLIC_KEY, subject.curve.curve_oid()]);
        let spki = der_seq(&[
            &spki_alg,
            &der_bit_string(subject.pair.public_key().as_ref()),
        ]);

        let mut exts = Vec::new();
        if is_ca {
            let bc = der_seq(&[&[0x01, 0x01, 0xff]]);
            exts.push(der_ext(OID_BASIC_CONSTRAINTS, true, &bc));
            exts.push(der_ext(OID_KEY_USAGE, true, &[0x03, 0x02, 0x01, 0x06]));
        } else {
            let bc = der_seq(&[]);
            exts.push(der_ext(OID_BASIC_CONSTRAINTS, false, &bc));
            exts.push(der_ext(OID_KEY_USAGE, true, &[0x03, 0x02, 0x07, 0x80]));
            let eku = der_seq(&[OID_SERVER_AUTH]);
            exts.push(der_ext(OID_EXT_KEY_USAGE, false, &eku));
            if let Some(dns) = san_dns {
                let san = der_seq(&[&der_tlv(0x82, dns.as_bytes())]);
                exts.push(der_ext(OID_SAN, false, &san));
            }
        }
        let ext_refs: Vec<&[u8]> = exts.iter().map(Vec::as_slice).collect();
        let ext_seq = der_seq(&ext_refs);
        let ext_field = der_tlv(0xa3, &ext_seq);

        let tbs = der_seq(&[
            &version,
            &serial_der,
            &sig_alg,
            &issuer_der,
            &validity,
            &subject_der,
            &spki,
            &ext_field,
        ]);
        let sig = issuer.pair.sign(&rng, &tbs).unwrap();
        let cert = der_seq(&[&tbs, &sig_alg, &der_bit_string(sig.as_ref())]);
        CertificateDer::from(cert)
    }

    fn verify(
        roots: &[CertificateDer<'static>],
        leaf: &CertificateDer<'static>,
        intermediates: &[CertificateDer<'static>],
    ) -> Result<ServerCertVerified, Error> {
        let anchors: Vec<TrustAnchor<'_>> = roots
            .iter()
            .map(|c| webpki::anchor_from_trusted_cert(c).unwrap())
            .collect();
        let verifier = NoP256CaVerifier::new(root_store_from(anchors));
        let now = UnixTime::since_unix_epoch(Duration::from_secs(1_796_000_000));
        let name = ServerName::try_from("hub.example.test").unwrap();
        verifier.verify_server_cert(leaf, intermediates, &name, &[], now)
    }

    #[test]
    fn allows_p384_ca_chain_with_p256_leaf() {
        let root_k = CertKey::generate(Curve::P384, "Test P384 Root");
        let inter_k = CertKey::generate(Curve::P384, "Test P384 Intermediate");
        let leaf_k = CertKey::generate(Curve::P256, "hub.example.test");
        let root = make_cert(&root_k, &root_k, 1, true, None);
        let inter = make_cert(&inter_k, &root_k, 2, true, None);
        let leaf = make_cert(&leaf_k, &inter_k, 3, false, Some("hub.example.test"));
        assert!(verify(&[root], &leaf, &[inter]).is_ok());
    }

    #[test]
    fn rejects_p256_intermediate_ca() {
        let root_k = CertKey::generate(Curve::P384, "Test P384 Root");
        let inter_k = CertKey::generate(Curve::P256, "Test P256 Intermediate");
        let leaf_k = CertKey::generate(Curve::P256, "hub.example.test");
        let root = make_cert(&root_k, &root_k, 1, true, None);
        let inter = make_cert(&inter_k, &root_k, 2, true, None);
        let leaf = make_cert(&leaf_k, &inter_k, 3, false, Some("hub.example.test"));
        assert!(verify(&[root], &leaf, &[inter]).is_err());
    }

    #[test]
    fn rejects_p256_root_ca() {
        let other_root_k = CertKey::generate(Curve::P384, "Unrelated P384 Root");
        let root_k = CertKey::generate(Curve::P256, "Test P256 Root");
        let inter_k = CertKey::generate(Curve::P384, "Test P384 Intermediate");
        let leaf_k = CertKey::generate(Curve::P256, "hub.example.test");
        let other_root = make_cert(&other_root_k, &other_root_k, 1, true, None);
        let root = make_cert(&root_k, &root_k, 2, true, None);
        let inter = make_cert(&inter_k, &root_k, 3, true, None);
        let leaf = make_cert(&leaf_k, &inter_k, 4, false, Some("hub.example.test"));
        assert!(root_store_from([webpki::anchor_from_trusted_cert(&root).unwrap()]).is_empty());
        assert!(verify(&[other_root, root], &leaf, &[inter]).is_err());
    }

    #[test]
    fn ignores_unused_p256_intermediate_when_p384_chain_is_valid() {
        let root_k = CertKey::generate(Curve::P384, "Test P384 Root");
        let good_inter_k = CertKey::generate(Curve::P384, "Test P384 Intermediate");
        let bad_inter_k = CertKey::generate(Curve::P256, "Unused P256 Intermediate");
        let leaf_k = CertKey::generate(Curve::P256, "hub.example.test");
        let root = make_cert(&root_k, &root_k, 1, true, None);
        let good_inter = make_cert(&good_inter_k, &root_k, 2, true, None);
        let bad_inter = make_cert(&bad_inter_k, &root_k, 3, true, None);
        let leaf = make_cert(&leaf_k, &good_inter_k, 4, false, Some("hub.example.test"));
        assert!(verify(&[root], &leaf, &[bad_inter, good_inter]).is_ok());
    }

    #[test]
    fn webpki_root_filter_drops_p256_roots_only() {
        let total = webpki_roots::TLS_SERVER_ROOTS.len();
        let kept = filtered_roots().len();
        assert!(kept > 100);
        assert!(kept < total);
    }
}
