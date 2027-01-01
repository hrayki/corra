use std::path::Path;

use corra_proto::images::{HeldImages, ImageLimits};
use corra_proto::*;
use serde_json::Value;

use crate::images::Shelf;

pub fn in_result(content: &Value) -> Vec<InputPart> {
    let parts = content.as_array().into_iter().flatten();
    parts
        .map(|p| {
            if p["type"] == "content" {
                &p["content"]
            } else {
                p
            }
        })
        .filter_map(data_of)
        .filter_map(|(media_type, data)| kept(media_type, data))
        .collect()
}

fn data_of(part: &Value) -> Option<(&str, &str)> {
    if part["type"] == "image" {
        let source = [&part["source"], part]
            .into_iter()
            .find(|s| s["data"].is_string())?;
        let media_type = source["media_type"]
            .as_str()
            .or(source["mimeType"].as_str());
        return Some((media_type.unwrap_or("image/png"), source["data"].as_str()?));
    }
    let uri = ["uri", "imageUrl"].iter().find_map(|k| part[*k].as_str())?;
    let (media_type, data) = uri.strip_prefix("data:")?.split_once(";base64,")?;
    media_type
        .starts_with("image/")
        .then_some((media_type, data))
}

fn kept(media_type: &str, data: &str) -> Option<InputPart> {
    use base64::Engine;
    let engine = base64::engine::general_purpose::STANDARD;
    let bytes = engine.decode(data.as_bytes()).ok()?;
    match crate::images::keep(&bytes, media_type, &Shelf::here()) {
        Ok(image) => Some(InputPart::StoredImage(image)),
        Err(e) => {
            tracing::warn!("couldn't keep an image from a tool's result: {e:#}");
            None
        }
    }
}

pub fn of_base64(data: &str) -> Vec<InputPart> {
    if data.is_empty() {
        return vec![];
    }
    kept("image/png", data).into_iter().collect()
}

pub fn saved_at(path: &str) -> InputPart {
    InputPart::File {
        name: path.rsplit('/').next().unwrap_or(path).to_string(),
        path: path.to_string(),
        size: 0,
        media_type: Some("image/*".into()),
        hub_copy: None,
    }
}

pub async fn show(event: &mut Event, agent: AgentKind, folder: &Path, shelf: &Shelf) {
    let Event::ItemCompleted { item, .. } = event else {
        return;
    };
    let ItemBody::ToolCall {
        name,
        input,
        output: Some(output),
        status,
        ..
    } = &mut item.body
    else {
        return;
    };
    if name == "Read"
        && *status == ToolStatus::Completed
        && output.images.is_empty()
        && let Some(path) = input["file_path"].as_str()
    {
        output.images.push(saved_at(path));
    }
    let limits = HarnessInfo::of(agent).images.limits;
    for part in std::mem::take(&mut output.images) {
        let shown = if let InputPart::File { path, .. } = &part {
            taken(path, folder, &limits, shelf).await
        } else {
            Some(part)
        };
        output.images.extend(shown);
    }
}

async fn taken(
    path: &str,
    folder: &Path,
    limits: &ImageLimits,
    shelf: &Shelf,
) -> Option<InputPart> {
    let file = folder.join(crate::paths::expand(path));
    if !file.is_file() || crate::images::sniff(&file).is_none() {
        return None;
    }
    let want = crate::images::Wanted {
        path: &file,
        name: path.rsplit('/').next().unwrap_or(path),
        shown_path: path,
        limits,
        share: crate::images::share(limits, &HeldImages::default(), 1)?,
    };
    match crate::images::take_one(want, shelf).await {
        Ok(image) => Some(InputPart::StoredImage(image)),
        Err(e) => {
            tracing::debug!("couldn't show the image {path} from a step: {e:#}");
            None
        }
    }
}
