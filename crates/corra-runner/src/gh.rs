use std::ffi::OsString;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::Result;
use corra_proto::runner::{GhSignIn, GithubAccount};

pub const NOT_GIVEN: &str =
    "gh has no GitHub sign-in here: Corra hasn't given this machine the hub's GitHub sign-in.";

fn wrapper() -> String {
    format!(
        r#"#!/bin/sh
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
dir=$(dirname -- "$here")
if [ ! -f "$dir/hosts.yml" ]; then
  if [ -f "$dir/withheld" ]; then
    cat "$dir/withheld" >&2
  else
    echo "{NOT_GIVEN}" >&2
  fi
  exit 1
fi
PATH=$(printf '%s\n' "$PATH" | tr ':' '\n' | grep -vxF -- "$here" | paste -sd: -)
export PATH
exec gh "$@"
"#
    )
}

pub fn bin() -> PathBuf {
    crate::paths::gh_config().join("bin")
}

pub fn with_wrapper(path: Option<OsString>) -> Option<OsString> {
    let bin = bin();
    let path = path.unwrap_or_default();
    let rest = std::env::split_paths(&path).filter(|p| *p != bin);
    std::env::join_paths(std::iter::once(bin.clone()).chain(rest)).ok()
}

pub fn apply(sign_in: &GhSignIn) -> Result<()> {
    let dir = crate::paths::gh_config();
    std::fs::create_dir_all(dir.join("bin"))?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let hosts = dir.join("hosts.yml");
    let withheld = dir.join("withheld");
    match sign_in {
        GhSignIn::Given(a) => {
            write_atomic(&hosts, hosts_yml(a).as_bytes(), 0o600)?;
            remove(&withheld)?;
        }
        GhSignIn::Withheld { why } => {
            remove(&hosts)?;
            write_atomic(&withheld, format!("{why}\n").as_bytes(), 0o600)?;
        }
    }
    let (path, script) = (bin().join("gh"), wrapper());
    if std::fs::read(&path).ok().as_deref() != Some(script.as_bytes()) {
        write_atomic(&path, script.as_bytes(), 0o755)?;
    }
    Ok(())
}

fn remove(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    let next = path.with_extension("next");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(&next)?;
    f.write_all(bytes)?;
    f.set_permissions(std::fs::Permissions::from_mode(mode))?;
    f.sync_all()?;
    std::fs::rename(&next, path)?;
    Ok(())
}

fn hosts_yml(a: &GithubAccount) -> String {
    let q = |s: &str| serde_json::to_string(s).unwrap_or_default();
    let (login, token) = (q(&a.login), q(&a.token));
    format!(
        "github.com:\n    users:\n        {login}:\n            oauth_token: {token}\n    git_protocol: https\n    oauth_token: {token}\n    user: {login}\n"
    )
}
