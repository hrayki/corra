use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use axum::Json;
use axum::extract::{Path as UrlPath, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::auth::AppState;

const SHELF: &str = "https://themes.corra.build";
const API: u32 = 1;
const FRESH: Duration = Duration::from_secs(60);
const RETRY: Duration = Duration::from_secs(60);
const LIST_WITHIN: Duration = Duration::from_secs(5);
const FILE_WITHIN: Duration = Duration::from_secs(120);
const KEEP_OLD: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const MAX_LIST: u64 = 4 << 20;
const MAX_FILE: u64 = 16 << 20;
const MAX_THEME: u64 = 48 << 20;
const MAX_FILES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ThemeFile {
    sha256: String,
    size: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Scene {
    file: String,
    #[serde(default)]
    front: bool,
    #[serde(default)]
    files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Theme {
    id: String,
    version: String,
    #[serde(default, skip_serializing)]
    api: u32,
    name: String,
    modes: Vec<Mode>,
    swatches: BTreeMap<Mode, BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scene: Option<Scene>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    credits: BTreeMap<Mode, String>,
    files: BTreeMap<String, ThemeFile>,
}

#[derive(Deserialize)]
struct List {
    themes: Vec<serde_json::Value>,
}

#[derive(Default)]
struct Known {
    themes: Vec<Theme>,
    loaded: bool,
    next: Option<Instant>,
}

pub struct Shelf {
    source: String,
    dir: PathBuf,
    known: Mutex<Known>,
}

fn plain(s: &str, most: usize) -> bool {
    !s.is_empty()
        && s.len() <= most
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn mime(name: &str) -> Option<&'static str> {
    let (stem, ext) = name.rsplit_once('.')?;
    let named = stem.len() <= 80
        && stem.starts_with(|c: char| c.is_ascii_alphanumeric())
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !named {
        return None;
    }
    Some(match ext {
        "css" => "text/css; charset=utf-8",
        "js" | "glsl" => "text/plain; charset=utf-8",
        "json" => "application/json",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "png" => "image/png",
        "jpg" => "image/jpeg",
        "svg" => "image/svg+xml",
        "woff2" => "font/woff2",
        "bin" => "application/octet-stream",
        _ => return None,
    })
}

fn sound(t: &Theme) -> Result<()> {
    if t.api != API {
        bail!("it's made for another version of Corra");
    }
    if !plain(&t.id, 40) || !plain(&t.version, 64) {
        bail!("its id or version isn't plain");
    }
    if t.name.is_empty() || t.name.chars().count() > 40 {
        bail!("its name is empty or too long");
    }
    if t.modes.is_empty() || t.modes.iter().any(|m| !t.swatches.contains_key(m)) {
        bail!("a mode has no swatch");
    }
    if t.files.len() > MAX_FILES || !t.files.contains_key("theme.css") {
        bail!("it has no theme.css, or too many files");
    }
    if let Some(s) = &t.scene
        && let Some(missing) = [&s.file]
            .into_iter()
            .chain(&s.files)
            .find(|f| !t.files.contains_key(*f))
    {
        bail!("its scene uses {missing}, which it doesn't hold");
    }
    for (name, f) in &t.files {
        if mime(name).is_none() {
            bail!("it can't hold a file named {name}");
        }
        if f.size > MAX_FILE {
            bail!("{name} is over {} MB", MAX_FILE >> 20);
        }
        if f.sha256.len() != 64 || !f.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("{name} has no sha256");
        }
    }
    if t.files.values().map(|f| f.size).sum::<u64>() > MAX_THEME {
        bail!("it's over {} MB", MAX_THEME >> 20);
    }
    Ok(())
}

fn read_list(bytes: &[u8]) -> Result<Vec<Theme>> {
    let list: List = serde_json::from_slice(bytes).context("reading the list of themes")?;
    let mut themes: Vec<Theme> = vec![];
    for v in list.themes {
        let id = v["id"].as_str().unwrap_or("without an id").to_owned();
        let read = serde_json::from_value::<Theme>(v)
            .map_err(anyhow::Error::from)
            .and_then(|t| sound(&t).map(|()| t));
        match read {
            Ok(t) if themes.iter().any(|x| x.id == t.id) => {
                tracing::warn!("the theme {id} is listed twice");
            }
            Ok(t) => themes.push(t),
            Err(e) => tracing::warn!("skipping the theme {id}: {e:#}"),
        }
    }
    Ok(themes)
}

impl Shelf {
    pub fn new(data: &Path) -> Shelf {
        let source = std::env::var("CORRA_THEMES")
            .ok()
            .map(|v| v.trim().trim_end_matches('/').to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| SHELF.into());
        Shelf::at(source, data)
    }

    pub fn at(source: String, data: &Path) -> Shelf {
        Shelf {
            source,
            dir: data.join("themes"),
            known: Mutex::default(),
        }
    }

    async fn read(
        &self,
        http: &reqwest::Client,
        name: &str,
        within: Duration,
        most: u64,
    ) -> Result<Vec<u8>> {
        if let Some(dir) = self.source.strip_prefix("file://") {
            return tokio::fs::read(Path::new(dir).join(name))
                .await
                .with_context(|| format!("reading {name} from {dir}"));
        }
        let url = format!("{}/{name}", self.source);
        let mut resp = http
            .get(&url)
            .timeout(within)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .with_context(|| format!("fetching {url}"))?;
        let mut bytes = vec![];
        while let Some(chunk) = resp.chunk().await? {
            if (bytes.len() + chunk.len()) as u64 > most {
                bail!("{url} is over {most} bytes");
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    async fn write(&self, name: &str, bytes: &[u8]) -> Result<()> {
        let to = self.dir.join(name);
        let folder = to.parent().context("a theme file has a folder")?;
        std::fs::create_dir_all(folder)?;
        let mut part = tempfile::NamedTempFile::new_in(folder)?;
        std::io::Write::write_all(&mut part, bytes)?;
        part.persist(&to)?;
        Ok(())
    }

    async fn themes(&self, http: &reqwest::Client) -> Vec<Theme> {
        let mut known = self.known.lock().await;
        if !known.loaded {
            known.loaded = true;
            if let Ok(kept) = std::fs::read(self.dir.join("list.json")) {
                known.themes = read_list(&kept).unwrap_or_default();
            }
        }
        if known.next.is_none_or(|at| Instant::now() >= at) {
            let read = self.read(http, "list.json", LIST_WITHIN, MAX_LIST).await;
            match read.and_then(|b| read_list(&b).map(|themes| (b, themes))) {
                Ok((bytes, themes)) => {
                    known.next =
                        (!self.source.starts_with("file://")).then(|| Instant::now() + FRESH);
                    known.themes = themes;
                    if let Err(e) = self.write("list.json", &bytes).await {
                        tracing::warn!("couldn't keep the list of themes: {e:#}");
                    }
                    self.forget_old(&known.themes);
                }
                Err(e) => {
                    known.next = Some(Instant::now() + RETRY);
                    tracing::info!("couldn't refresh the themes: {e:#}");
                }
            }
        }
        known.themes.clone()
    }

    fn forget_old(&self, listed: &[Theme]) {
        let folders = |dir: &Path| -> Vec<PathBuf> {
            let Ok(all) = std::fs::read_dir(dir) else {
                return vec![];
            };
            all.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect()
        };
        let named = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
        for theme in folders(&self.dir) {
            for version in folders(&theme) {
                let current = listed.iter().any(|t| {
                    named(&theme).as_ref() == Some(&t.id)
                        && named(&version).as_ref() == Some(&t.version)
                });
                let old = std::fs::metadata(&version)
                    .and_then(|m| m.modified())
                    .is_ok_and(|at| {
                        SystemTime::now()
                            .duration_since(at)
                            .is_ok_and(|age| age > KEEP_OLD)
                    });
                if !current
                    && old
                    && let Err(e) = std::fs::remove_dir_all(&version)
                {
                    tracing::warn!("couldn't remove an old theme: {e}");
                }
            }
        }
    }

    async fn file(
        &self,
        http: &reqwest::Client,
        id: &str,
        version: &str,
        name: &str,
    ) -> Result<Option<Vec<u8>>> {
        let path = format!("{id}/{version}/{name}");
        if let Ok(kept) = tokio::fs::read(self.dir.join(&path)).await {
            return Ok(Some(kept));
        }
        let themes = self.themes(http).await;
        let Some(file) = themes
            .iter()
            .find(|t| t.id == id && t.version == version)
            .and_then(|t| t.files.get(name))
        else {
            return Ok(None);
        };
        let bytes = self.read(http, &path, FILE_WITHIN, file.size).await?;
        let sum = crate::blobs::sha256_hex(&bytes);
        if sum != file.sha256 {
            bail!("{path} isn't the file its list names");
        }
        if let Err(e) = self.write(&path, &bytes).await {
            tracing::warn!("couldn't keep {path}: {e:#}");
        }
        Ok(Some(bytes))
    }
}

pub async fn list(State(s): State<AppState>) -> Response {
    let themes = s.themes.themes(s.hub.http()).await;
    ([(header::CACHE_CONTROL, "no-cache")], Json(themes)).into_response()
}

pub async fn file(
    State(s): State<AppState>,
    UrlPath((id, version, name)): UrlPath<(String, String, String)>,
) -> Response {
    let Some(mime) = mime(&name).filter(|_| plain(&id, 40) && plain(&version, 64)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match s.themes.file(s.hub.http(), &id, &version, &name).await {
        Ok(Some(bytes)) => (
            [
                (header::CONTENT_TYPE, mime),
                (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
                (
                    header::CONTENT_SECURITY_POLICY,
                    "default-src 'none'; style-src 'unsafe-inline'; sandbox",
                ),
            ],
            bytes,
        )
            .into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => {
            tracing::warn!("couldn't get {id}'s {name}: {e:#}");
            (StatusCode::BAD_GATEWAY, "couldn't download the theme").into_response()
        }
    }
}
