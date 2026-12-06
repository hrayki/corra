use anyhow::{Context, Result, anyhow, bail};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{
    ECDSA_P384_SHA384_ASN1, ECDSA_P384_SHA384_ASN1_SIGNING, EcdsaKeyPair, KeyPair, ML_DSA_87,
    ML_DSA_87_SIGNING, PqdsaKeyPair, UnparsedPublicKey,
};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

pub const BUILT_IN_PUBKEY: Option<&str> = Some(
    r#"{"version":1,"mldsa87":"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","p384":"BDF/dCxWYkydnTd3BlLdVVCs3cvYHnmxqqiIKJno9rMBQeH2Hq38BngmQK5SPbsqllyW32lz6wEeobiBw7NZDr57ruYeEeoO7U1QBE6Qr/kKh79RA7Dyf5FcIuOrMOeXJQ=="}"#,
);

const DOMAIN: &[u8] = b"corra-release-v1\n";
const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicKeys {
    pub mldsa87: Vec<u8>,
    pub p384: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WireKeys {
    version: u32,
    mldsa87: String,
    p384: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WireSig {
    version: u32,
    mldsa87: String,
    p384: String,
}

pub struct GeneratedKeys {
    pub mldsa87_pkcs8_b64: String,
    pub p384_pkcs8_b64: String,
    pub public_json: String,
    pub public: PublicKeys,
}

impl PublicKeys {
    pub fn to_json(&self) -> Result<String> {
        let w = WireKeys {
            version: FORMAT_VERSION,
            mldsa87: STANDARD.encode(&self.mldsa87),
            p384: STANDARD.encode(&self.p384),
        };
        Ok(serde_json::to_string(&w)?)
    }

    pub fn from_json(text: &str) -> Result<Self> {
        let w: WireKeys =
            serde_json::from_str(text.trim()).context("parsing release public keys")?;
        if w.version != FORMAT_VERSION {
            bail!("unsupported release public key version {}", w.version);
        }
        let mldsa87 = decode_b64(&w.mldsa87, "mldsa87 public key")?;
        let p384 = decode_b64(&w.p384, "p384 public key")?;
        if mldsa87.is_empty() || p384.is_empty() {
            bail!("release public keys must not be empty");
        }
        Ok(Self { mldsa87, p384 })
    }
}

fn decode_b64(raw: &str, label: &str) -> Result<Vec<u8>> {
    let clean: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    STANDARD
        .decode(&clean)
        .with_context(|| format!("decoding {label}"))
}

fn signing_payload(sums: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(DOMAIN.len() + sums.len());
    out.extend_from_slice(DOMAIN);
    out.extend_from_slice(sums);
    out
}

pub fn generate() -> Result<GeneratedKeys> {
    let rng = SystemRandom::new();
    let pq = PqdsaKeyPair::generate(&ML_DSA_87_SIGNING)
        .map_err(|_| anyhow!("generating ML-DSA-87 keypair"))?;
    let pq_doc = pq
        .to_pkcs8v1()
        .map_err(|_| anyhow!("encoding ML-DSA-87 private key"))?;
    let ec_doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P384_SHA384_ASN1_SIGNING, &rng)
        .map_err(|_| anyhow!("generating P-384 keypair"))?;
    let ec = EcdsaKeyPair::from_pkcs8(&ECDSA_P384_SHA384_ASN1_SIGNING, ec_doc.as_ref())
        .map_err(|_| anyhow!("loading generated P-384 keypair"))?;
    let public = PublicKeys {
        mldsa87: pq.public_key().as_ref().to_vec(),
        p384: ec.public_key().as_ref().to_vec(),
    };
    let public_json = public.to_json()?;
    Ok(GeneratedKeys {
        mldsa87_pkcs8_b64: STANDARD.encode(pq_doc.as_ref()),
        p384_pkcs8_b64: STANDARD.encode(ec_doc.as_ref()),
        public_json,
        public,
    })
}

pub fn sign(sums: &[u8], mldsa87_pkcs8_b64: &str, p384_pkcs8_b64: &str) -> Result<Vec<u8>> {
    let pq_der = decode_b64(mldsa87_pkcs8_b64, "ML-DSA-87 private key")?;
    let ec_der = decode_b64(p384_pkcs8_b64, "P-384 private key")?;
    let pq = PqdsaKeyPair::from_pkcs8(&ML_DSA_87_SIGNING, &pq_der)
        .map_err(|_| anyhow!("invalid ML-DSA-87 PKCS#8 private key"))?;
    let ec = EcdsaKeyPair::from_pkcs8(&ECDSA_P384_SHA384_ASN1_SIGNING, &ec_der)
        .map_err(|_| anyhow!("invalid P-384 PKCS#8 private key"))?;

    let payload = signing_payload(sums);
    let mut pq_sig = vec![0u8; ML_DSA_87_SIGNING.signature_len()];
    let pq_len = pq
        .sign(&payload, &mut pq_sig)
        .map_err(|_| anyhow!("signing with ML-DSA-87 failed"))?;
    pq_sig.truncate(pq_len);

    let rng = SystemRandom::new();
    let ec_sig = ec
        .sign(&rng, &payload)
        .map_err(|_| anyhow!("signing with P-384 failed"))?;

    let wire = WireSig {
        version: FORMAT_VERSION,
        mldsa87: STANDARD.encode(&pq_sig),
        p384: STANDARD.encode(ec_sig.as_ref()),
    };
    let mut out = serde_json::to_vec_pretty(&wire)?;
    out.push(b'\n');

    let pub_keys = PublicKeys {
        mldsa87: pq.public_key().as_ref().to_vec(),
        p384: ec.public_key().as_ref().to_vec(),
    };
    verify(&pub_keys, sums, &out).context("self-verifying newly created signature")?;
    Ok(out)
}

pub fn verify(keys: &PublicKeys, sums: &[u8], sig_bytes: &[u8]) -> Result<()> {
    let wire: WireSig = serde_json::from_slice(sig_bytes).context("parsing release signature")?;
    if wire.version != FORMAT_VERSION {
        bail!("unsupported release signature version {}", wire.version);
    }
    let pq_sig = decode_b64(&wire.mldsa87, "ML-DSA-87 signature")?;
    let ec_sig = decode_b64(&wire.p384, "P-384 signature")?;
    let payload = signing_payload(sums);

    UnparsedPublicKey::new(&ML_DSA_87, &keys.mldsa87)
        .verify(&payload, &pq_sig)
        .map_err(|_| anyhow!("ML-DSA-87 release signature is invalid"))?;
    UnparsedPublicKey::new(&ECDSA_P384_SHA384_ASN1, &keys.p384)
        .verify(&payload, &ec_sig)
        .map_err(|_| anyhow!("ECDSA P-384 release signature is invalid"))?;
    Ok(())
}

pub fn release_public_keys() -> Result<Option<PublicKeys>> {
    if let Ok(raw) = std::env::var("CORRA_RELEASE_PUBKEY") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Ok(Some(PublicKeys::from_json(trimmed)?));
        }
    }
    match BUILT_IN_PUBKEY {
        Some(raw) => Ok(Some(PublicKeys::from_json(raw)?)),
        None => Ok(None),
    }
}

pub fn require_signed_env() -> bool {
    std::env::var("CORRA_REQUIRE_SIGNED")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "yes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hybrid_sign_and_verify_requires_both_signatures() {
        let keys = generate().unwrap();
        let loaded = PublicKeys::from_json(&keys.public_json).unwrap();
        assert_eq!(loaded, keys.public);

        let sums = b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  corra-hub\n";
        let sig = sign(sums, &keys.mldsa87_pkcs8_b64, &keys.p384_pkcs8_b64).unwrap();
        verify(&loaded, sums, &sig).unwrap();

        let tampered =
            b"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb  corra-hub\n";
        assert!(verify(&loaded, tampered, &sig).is_err());

        let mut parsed: WireSig = serde_json::from_slice(&sig).unwrap();
        let mut pq = STANDARD.decode(&parsed.mldsa87).unwrap();
        pq[0] ^= 0x01;
        parsed.mldsa87 = STANDARD.encode(&pq);
        let bad_pq = serde_json::to_vec(&parsed).unwrap();
        let err = verify(&loaded, sums, &bad_pq).unwrap_err();
        assert!(err.to_string().contains("ML-DSA-87"), "{err:#}");

        let mut parsed: WireSig = serde_json::from_slice(&sig).unwrap();
        let mut ec = STANDARD.decode(&parsed.p384).unwrap();
        let last = ec.len() - 1;
        ec[last] ^= 0x01;
        parsed.p384 = STANDARD.encode(&ec);
        let bad_ec = serde_json::to_vec(&parsed).unwrap();
        let err = verify(&loaded, sums, &bad_ec).unwrap_err();
        assert!(err.to_string().contains("P-384"), "{err:#}");

        let other = generate().unwrap();
        assert!(verify(&other.public, sums, &sig).is_err());
    }

    #[test]
    fn built_in_public_key_parses_with_expected_key_lengths() {
        let keys = PublicKeys::from_json(BUILT_IN_PUBKEY.expect("built-in pubkey")).unwrap();
        assert_eq!(keys.mldsa87.len(), 2592);
        assert_eq!(keys.p384.len(), 97);
    }
}
