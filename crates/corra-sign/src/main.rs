use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};
use corra_sign::release::Policy;

const USAGE: &str =
    "usage: corra-sign keygen | sign SHA256SUMS | verify SHA256SUMS [SHA256SUMS.sig]";

fn env(k: &str) -> Result<String> {
    std::env::var(k)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| anyhow!("{k} is not set"))
}

fn read(path: &PathBuf) -> Result<Vec<u8>> {
    std::fs::read(path).with_context(|| format!("reading {}", path.display()))
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let sums = || args.get(1).map(PathBuf::from).ok_or_else(|| anyhow!(USAGE));
    let sig_of = |sums: &PathBuf| PathBuf::from(format!("{}.sig", sums.display()));
    match args.first().map(String::as_str) {
        Some("keygen") => {
            let keys = corra_sign::generate()?;
            println!("CORRA_RELEASE_KEY_MLDSA87={}", keys.mldsa87_pkcs8_b64);
            println!("CORRA_RELEASE_KEY_P384={}", keys.p384_pkcs8_b64);
            println!("CORRA_RELEASE_PUBKEY='{}'", keys.public_json);
        }
        Some("sign") => {
            let sums = sums()?;
            let sig = corra_sign::sign(
                &read(&sums)?,
                &env("CORRA_RELEASE_KEY_MLDSA87")?,
                &env("CORRA_RELEASE_KEY_P384")?,
            )?;
            let out = sig_of(&sums);
            std::fs::write(&out, sig).with_context(|| format!("writing {}", out.display()))?;
        }
        Some("verify") => {
            let sums = sums()?;
            let sig = args
                .get(2)
                .map(PathBuf::from)
                .unwrap_or_else(|| sig_of(&sums));
            Policy::from_env()?
                .latched(true)
                .verify(&read(&sums)?, Some(&read(&sig)?), &[])?;
            println!("ok");
        }
        _ => bail!(USAGE),
    }
    Ok(())
}
