use std::fmt;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, RSA_PKCS1_SHA256, RsaKeyPair,
};
use base64::Engine;
use serde_json::json;

use super::discovery::SignInServer;
use super::grant::{Refusal, assertion_form, encode, send, tokens};
use super::{Registered, Source, Tokens, now, random};
use crate::error::{Error, Result};
use crate::net::Net;

const ASSERTION_LIFETIME: u64 = 300;

#[derive(Clone)]
pub struct Machine {
    pub client_id: String,
    pub key: MachineKey,
    pub scopes: Vec<String>,
}

#[derive(Clone)]
pub enum MachineKey {
    Secret(String),
    Signed {
        key: SigningKey,
        key_id: Option<String>,
    },
}

#[derive(Clone)]
pub enum SigningKey {
    Es256(String),
    Rs256(String),
}

impl fmt::Debug for Machine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Machine")
            .field("client_id", &self.client_id)
            .field("scopes", &self.scopes)
            .finish_non_exhaustive()
    }
}

impl Machine {
    pub(crate) fn secrets(&self) -> Vec<String> {
        match &self.key {
            MachineKey::Secret(secret) => vec![secret.clone()],
            MachineKey::Signed { .. } => Vec::new(),
        }
    }

    pub(crate) fn registered(&self, server: &SignInServer) -> Registered {
        let secret = match &self.key {
            MachineKey::Secret(secret) => Some(secret.clone()),
            MachineKey::Signed { .. } => None,
        };
        Registered {
            id: self.client_id.clone(),
            proof: server.proof(None),
            secret,
            source: Source::Pasted,
            ends_at: None,
        }
    }

    pub(crate) async fn tokens(
        &self,
        net: &Net,
        server: &SignInServer,
        resource: &str,
        scopes: &[String],
    ) -> Result<Tokens, Refusal> {
        let mut form = vec![
            ("grant_type", "client_credentials".to_string()),
            ("resource", resource.to_string()),
        ];
        if !scopes.is_empty() {
            form.push(("scope", scopes.join(" ")));
        }
        match &self.key {
            MachineKey::Secret(_) => {
                tokens(net, &server.token, &self.registered(server), form).await
            }
            MachineKey::Signed { key, key_id } => {
                let signed = self.assertion(key, key_id.as_deref(), &server.issuer)?;
                form.extend(assertion_form(signed));
                let url = net.handed_url(&server.token)?;
                send(net, net.client_for(&url).post(url), form).await
            }
        }
    }

    fn assertion(&self, key: &SigningKey, key_id: Option<&str>, issuer: &str) -> Result<String> {
        let mut header = json!({ "alg": key.name(), "typ": "JWT" });
        if let Some(id) = key_id {
            header["kid"] = json!(id);
        }
        let at = now();
        let claims = json!({
            "iss": self.client_id,
            "sub": self.client_id,
            "aud": issuer,
            "jti": random()?,
            "iat": at,
            "exp": at + ASSERTION_LIFETIME,
        });
        let signed = format!(
            "{}.{}",
            encode(header.to_string().as_bytes()),
            encode(claims.to_string().as_bytes())
        );
        let signature = key.sign(signed.as_bytes())?;
        Ok(format!("{signed}.{}", encode(&signature)))
    }
}

impl SigningKey {
    fn name(&self) -> &'static str {
        match self {
            SigningKey::Es256(_) => "ES256",
            SigningKey::Rs256(_) => "RS256",
        }
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>> {
        let unusable = || Error::Settings(format!("the {} key can't be used", self.name()));
        let random = SystemRandom::new();
        match self {
            SigningKey::Es256(pem) => {
                let key = pkcs8(pem).ok_or_else(unusable)?;
                let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &key)
                    .map_err(|_| unusable())?;
                let signature = pair.sign(&random, message).map_err(|_| unusable())?;
                Ok(signature.as_ref().to_vec())
            }
            SigningKey::Rs256(pem) => {
                let key = pkcs8(pem).ok_or_else(unusable)?;
                let pair = RsaKeyPair::from_pkcs8(&key).map_err(|_| unusable())?;
                let mut signature = vec![0; pair.public_modulus_len()];
                pair.sign(&RSA_PKCS1_SHA256, &random, message, &mut signature)
                    .map_err(|_| unusable())?;
                Ok(signature)
            }
        }
    }
}

fn pkcs8(pem: &str) -> Option<Vec<u8>> {
    let inside = pem
        .split_once("-----BEGIN PRIVATE KEY-----")?
        .1
        .split_once("-----END PRIVATE KEY-----")?
        .0;
    let text: String = inside.split_whitespace().collect();
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
    use aws_lc_rs::rsa::KeySize;
    use aws_lc_rs::signature::{KeyPair, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};

    use super::*;

    #[test]
    fn a_key_as_people_paste_it_signs_what_its_public_half_accepts() {
        let pair = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
        let der: Pkcs8V1Der = pair.as_der().unwrap();
        let text = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
        let lines: Vec<String> = text
            .as_bytes()
            .chunks(64)
            .map(|line| String::from_utf8_lossy(line).into())
            .collect();
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\r\n{}\r\n-----END PRIVATE KEY-----\r\n",
            lines.join("\r\n")
        );
        let signature = SigningKey::Rs256(pem.clone()).sign(b"claims").unwrap();
        let public = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, pair.public_key());
        public.verify(b"claims", &signature).unwrap();
        for bad in [pem.replace(" PRIVATE", " RSA PRIVATE"), String::new()] {
            assert!(matches!(
                SigningKey::Rs256(bad).sign(b""),
                Err(Error::Settings(_))
            ));
        }
        assert!(SigningKey::Es256(pem).sign(b"").is_err());
    }
}
