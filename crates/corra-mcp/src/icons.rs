use base64::Engine;
use rmcp::model::Icon;
use url::Url;

use crate::error::{Error, Result};
use crate::net::Net;

const LARGEST_ICON: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub mime_type: &'static str,
    pub bytes: Vec<u8>,
}

pub(crate) async fn fetch(net: &Net, icon: &Icon) -> Result<Picture> {
    let bytes = match icon.src.strip_prefix("data:") {
        Some(inline) => decode(inline)?,
        None => {
            let url = net.handed_url(&icon.src)?;
            let request = reqwest_without_keys(net, url);
            let answer = net.send(request, LARGEST_ICON).await?;
            if !answer.ok() {
                return Err(unusable());
            }
            answer.body
        }
    };
    let mime_type = kind(&bytes).ok_or_else(unusable)?;
    Ok(Picture { mime_type, bytes })
}

fn reqwest_without_keys(net: &Net, url: Url) -> reqwest::RequestBuilder {
    net.client_for(&url).get(url).header("accept", "image/*")
}

fn unusable() -> Error {
    Error::Protocol("its icon isn't a picture".to_string())
}

fn decode(inline: &str) -> Result<Vec<u8>> {
    let (about, data) = inline.split_once(',').ok_or_else(unusable)?;
    if !about.ends_with(";base64") {
        return Err(unusable());
    }
    if data.len() > LARGEST_ICON * 4 / 3 + 4 {
        return Err(Error::TooLarge);
    }
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| unusable())
}

fn kind(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => {
            let text = std::str::from_utf8(bytes).ok()?.trim_start();
            let drawn = text.starts_with("<svg") || text.starts_with("<?xml");
            (drawn && text.contains("<svg")).then_some("image/svg+xml")
        }
    }
}
