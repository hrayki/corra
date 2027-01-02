use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use base64::Engine;
use corra_proto::images::{HeldImages, ImageRef};
use corra_proto::mcp::{McpReach, ToolPart};
use corra_proto::{HarnessInfo, InputPart};
use serde_json::{Value, json};

use super::Looks;

const LONG: usize = 40_000;
const LOGGED: usize = 256 << 10;

#[derive(Default)]
pub struct Fitted {
    pub result: Value,
    pub text: String,
    pub images: Vec<ImageRef>,
    pub parts: Vec<ToolPart>,
}

pub(super) struct Fitting<'a> {
    pub(super) looks: &'a Looks,
    pub(super) reach: &'a McpReach,
    pub(super) folder: &'a Path,
    held: HeldImages,
    left: usize,
    blocks: Vec<Value>,
    said: Vec<String>,
    images: Vec<ImageRef>,
    parts: Vec<ToolPart>,
}

fn text(said: impl Into<String>) -> Value {
    json!({ "type": "text", "text": said.into() })
}

fn kilobytes(n: u64) -> String {
    if n < 1000 {
        format!("{n} bytes")
    } else {
        format!("{} KB", n / 1000)
    }
}

pub(super) fn cut(said: &mut String, most: usize) {
    if said.len() <= most {
        return;
    }
    let at = said.floor_char_boundary(most);
    let left = said[at..].chars().count();
    said.truncate(at);
    said.push_str(&format!("\n… {left} more characters"));
}

fn file_name(uri: &str, media_type: &str) -> String {
    let last = uri.rsplit(['/', ':']).next().unwrap_or_default();
    let kept: String = last
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .take(80)
        .collect();
    let stem = kept.trim_start_matches('.');
    let id = uuid::Uuid::now_v7().simple().to_string();
    let id = &id[id.len() - 8..];
    if stem.contains('.') {
        return format!("{id}-{stem}");
    }
    let known = mime_guess::get_mime_extensions_str(media_type).and_then(|all| all.first());
    let stem = if stem.is_empty() { "file" } else { stem };
    format!("{id}-{stem}.{}", known.unwrap_or(&"bin"))
}

fn bytes_of(data: &Value) -> Result<Vec<u8>> {
    let data = data.as_str().ok_or_else(|| anyhow!("it has no data"))?;
    Ok(base64::engine::general_purpose::STANDARD.decode(data.trim())?)
}

pub(super) async fn save(folder: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf> {
    tokio::fs::create_dir_all(folder).await?;
    let path = folder.join(name);
    tokio::fs::write(&path, bytes).await?;
    Ok(path)
}

impl Fitting<'_> {
    pub(super) fn new<'a>(looks: &'a Looks, reach: &'a McpReach, folder: &'a Path) -> Fitting<'a> {
        Fitting {
            looks,
            reach,
            folder,
            held: looks.out.held(),
            left: 0,
            blocks: vec![],
            said: vec![],
            images: vec![],
            parts: vec![],
        }
    }

    fn say(&mut self, said: String) {
        self.blocks.push(text(said.clone()));
        self.said.push(said);
    }

    fn lost(&mut self, what: &str, e: &anyhow::Error) {
        self.say(format!("{what} couldn't be read: {e:#}"));
    }

    async fn picture(&mut self, block: &Value, data: &Value, uri: &str) -> Result<()> {
        let media_type = block["mimeType"].as_str().unwrap_or("image/png");
        let bytes = bytes_of(data)?;
        let name = file_name(uri, media_type);
        let original = save(self.folder, &name, &bytes).await?;
        let shown = original.to_string_lossy().into_owned();
        let harness = HarnessInfo::of(self.looks.agent);
        let limits = harness.images.of(self.looks.out.model().as_deref());
        let taken = match crate::images::share(limits, &self.held, self.left) {
            Some(share) => {
                let want = crate::images::Wanted {
                    path: &original,
                    name: &name,
                    shown_path: &shown,
                    limits,
                    share,
                };
                crate::images::take_one(want, &self.looks.shelf).await
            }
            None => Err(anyhow!(
                "the conversation already holds as many pictures as it takes"
            )),
        };
        let mut image = match taken {
            Ok(image) => image,
            Err(e) => {
                let file = self.keep(&bytes, media_type, &name)?;
                self.parts.push(ToolPart::File {
                    uri: uri.into(),
                    file: Box::new(file),
                });
                self.say(format!("A picture, saved at {shown}, not shown here: {e}"));
                return Ok(());
            }
        };
        let fitted = self.looks.shelf.read(&image.sha256)?;
        let data = base64::engine::general_purpose::STANDARD.encode(&fitted);
        let mut out = json!({ "type": "image", "data": data, "mimeType": image.media_type });
        if block["annotations"].is_object() {
            out["annotations"] = block["annotations"].clone();
        }
        self.blocks.push(out);
        if fitted == bytes {
            tokio::fs::remove_file(&original).await?;
            image.path = None;
        } else {
            self.say(format!("The picture in its full size is at {shown}"));
        }
        self.held.add(&image, limits);
        self.images.push(image);
        Ok(())
    }

    fn keep(&self, bytes: &[u8], media_type: &str, name: &str) -> Result<ImageRef> {
        Ok(ImageRef {
            media_type: media_type.into(),
            sha256: self.looks.shelf.put(bytes)?,
            size: bytes.len() as u64,
            name: Some(name.into()),
            width: None,
            height: None,
            path: None,
            thumb: None,
        })
    }

    async fn file(&mut self, media_type: &str, data: &Value, uri: Option<&str>) -> Result<()> {
        let bytes = bytes_of(data)?;
        let name = file_name(uri.unwrap_or("sound"), media_type);
        let path = save(self.folder, &name, &bytes).await?;
        let file = Box::new(self.keep(&bytes, media_type, &name)?);
        let size = kilobytes(bytes.len() as u64);
        let path = path.display();
        match uri {
            Some(uri) => {
                self.say(format!("{uri} ({media_type}, {size}) is saved at {path}"));
                let uri = uri.into();
                self.parts.push(ToolPart::File { uri, file });
            }
            None => {
                self.say(format!("A sound ({media_type}, {size}), saved at {path}"));
                self.parts.push(ToolPart::Sound { file });
            }
        }
        Ok(())
    }

    fn link(&mut self, block: &Value) {
        let own = |k: &str| block[k].as_str().map(String::from);
        let uri = own("uri").unwrap_or_default();
        let name = own("title").or(own("name")).unwrap_or_else(|| uri.clone());
        let (description, media_type) = (own("description"), own("mimeType"));
        let about = [&description, &media_type].into_iter().flatten();
        let about: Vec<&str> = about.map(String::as_str).collect();
        let about = if about.is_empty() {
            String::new()
        } else {
            format!(" ({})", about.join(", "))
        };
        self.say(format!("Link to {name}: {uri}{about}"));
        self.parts.push(ToolPart::Link {
            uri,
            name,
            description,
            media_type,
        });
    }

    async fn block(&mut self, block: &Value) {
        let kind = block["type"].as_str().unwrap_or_default();
        let resource = &block["resource"];
        let uri = resource["uri"].as_str().unwrap_or_default();
        let media_type = |of: &Value, usual: &str| {
            let said = of["mimeType"].as_str().filter(|t| !t.is_empty());
            said.unwrap_or(usual).to_string()
        };
        match kind {
            "text" => {
                self.said
                    .push(block["text"].as_str().unwrap_or_default().into());
                self.blocks.push(block.clone());
            }
            "image" => {
                if let Err(e) = self.picture(block, &block["data"], "picture").await {
                    self.lost("A picture", &e);
                }
            }
            "audio" => {
                let media_type = media_type(block, "audio/wav");
                if let Err(e) = self.file(&media_type, &block["data"], None).await {
                    self.lost("A sound", &e);
                }
            }
            "resource" if resource["blob"].is_string() => {
                let media_type = media_type(resource, "application/octet-stream");
                let kept = if media_type.starts_with("image/") {
                    self.picture(resource, &resource["blob"], uri).await
                } else {
                    self.file(&media_type, &resource["blob"], Some(uri)).await
                };
                if let Err(e) = kept {
                    self.lost(uri, &e);
                }
            }
            "resource" => {
                let said = resource["text"].as_str().unwrap_or_default();
                self.say(format!("{uri}:\n{said}"));
            }
            "resource_link" => self.link(block),
            _ => self.blocks.push(block.clone()),
        }
    }

    fn structured(&mut self, value: &Value) -> bool {
        let json = value.to_string();
        let told = self
            .said
            .iter()
            .any(|said| serde_json::from_str::<Value>(said).is_ok_and(|v| v == *value));
        if json.len() <= LOGGED {
            self.parts.push(ToolPart::Structured {
                value: value.clone(),
            });
        }
        if !self.reach.structured && !told {
            self.say(json);
        }
        self.reach.structured
    }

    async fn whole_if_long(&mut self) {
        let long: usize = self.said.iter().map(String::len).sum();
        if self.reach.keeps_long_answers || long <= LONG {
            return;
        }
        let whole = self.said.join("\n");
        match save(
            self.folder,
            &file_name("answer.txt", "text/plain"),
            whole.as_bytes(),
        )
        .await
        {
            Ok(path) => self.blocks.push(text(format!(
                "If you see only part of this answer, the whole of it is at {}",
                path.display()
            ))),
            Err(e) => tracing::warn!("couldn't save a long answer of an MCP server: {e:#}"),
        }
    }

    pub(super) async fn fit(mut self, mut result: Value) -> Fitted {
        let content = match result["content"].take() {
            Value::Array(blocks) => blocks,
            _ => vec![],
        };
        let is_picture = |b: &&Value| {
            b["type"] == "image"
                || b["resource"]["blob"].is_string()
                    && b["resource"]["mimeType"]
                        .as_str()
                        .is_some_and(|t| t.starts_with("image/"))
        };
        self.left = content.iter().filter(is_picture).count();
        for block in &content {
            self.block(block).await;
            if is_picture(&block) {
                self.left -= 1;
            }
        }
        let structured = result.get("structuredContent").cloned();
        if let Some(value) = structured.filter(|v| !v.is_null())
            && !self.structured(&value)
            && let Some(fields) = result.as_object_mut()
        {
            fields.remove("structuredContent");
        }
        self.whole_if_long().await;
        result["content"] = Value::Array(self.blocks);
        let mut said = self.said.join("\n");
        cut(&mut said, LOGGED);
        Fitted {
            result,
            text: said,
            images: self.images,
            parts: self.parts,
        }
    }
}

pub(super) async fn read_resource(mut result: Value, folder: &Path) -> Value {
    for c in result["contents"].as_array_mut().into_iter().flatten() {
        let uri = c["uri"].as_str().unwrap_or_default().to_string();
        let media_type = c["mimeType"].as_str().unwrap_or("application/octet-stream");
        if !c["blob"].is_string() {
            continue;
        }
        let saved = match bytes_of(&c["blob"]) {
            Ok(bytes) => {
                let size = kilobytes(bytes.len() as u64);
                save(folder, &file_name(&uri, media_type), &bytes)
                    .await
                    .map(|path| (path, size))
            }
            Err(e) => Err(e),
        };
        let said = match saved {
            Ok((path, size)) => {
                format!(
                    "{uri} ({media_type}, {size}) is saved at {}",
                    path.display()
                )
            }
            Err(e) => format!("{uri} couldn't be read: {e:#}"),
        };
        *c = json!({ "uri": uri, "mimeType": "text/plain", "text": said });
    }
    result
}

pub fn stored(images: Vec<ImageRef>) -> Vec<InputPart> {
    images.into_iter().map(InputPart::StoredImage).collect()
}

#[cfg(test)]
mod tests {
    use corra_proto::AgentKind;

    use super::*;

    fn base64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    #[tokio::test]
    async fn an_answer_reaches_the_agent_and_the_log_with_every_part_as_what_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let (out, _events) = tokio::sync::mpsc::unbounded_channel();
        let looks = Looks {
            out: crate::agents::session::Out::new(out),
            agent: AgentKind::Claude,
            shelf: crate::images::Shelf::at(dir.path().join("shelf")),
            parks_results: true,
        };
        let mut png = std::io::Cursor::new(vec![]);
        image::RgbImage::from_fn(2700, 900, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 90])
        })
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
        let png = png.into_inner();
        let folder = dir.path().join("uploads");
        let reach = McpReach {
            keeps_long_answers: false,
            ..Default::default()
        };
        let answer = json!({
            "content": [
                { "type": "image", "mimeType": "image/png", "data": base64(&png) },
                { "type": "audio", "mimeType": "audio/wav", "data": base64(b"tick") },
                { "type": "resource", "resource": { "uri": "desk://../../etc/plan.pdf", "mimeType": "application/pdf", "blob": base64(b"%PDF") } },
                { "type": "resource_link", "uri": "https://desk.example/a", "name": "a" },
                { "type": "audio", "mimeType": "audio/wav", "data": "not base64!" },
                { "type": "text", "text": "é".repeat(200_000) },
            ],
            "structuredContent": { "total": 7 },
            "isError": true,
        });
        let fitted = Fitting::new(&looks, &reach, &folder).fit(answer).await;

        let limits = HarnessInfo::of(AgentKind::Claude).images.of(None).clone();
        let content = fitted.result["content"].as_array().unwrap();
        let shown = bytes_of(&content[0]["data"]).unwrap();
        let shown = image::load_from_memory(&shown).unwrap();
        assert!(shown.width() <= limits.long_edge);
        assert_eq!(fitted.images.len(), 1);
        assert_eq!(fitted.result["isError"], true);
        assert!(fitted.result.get("structuredContent").is_none());

        let told: Vec<&str> = content.iter().filter_map(|b| b["text"].as_str()).collect();
        let at = |starts: &str| -> Vec<u8> {
            let line = told.iter().find(|t| t.starts_with(starts)).unwrap();
            let path = line.rsplit(" at ").next().unwrap();
            assert!(path.starts_with(folder.to_str().unwrap()), "{path}");
            std::fs::read(path).unwrap()
        };
        assert!(at("The picture in its full size") == png);
        assert_eq!(at("A sound (audio/wav"), b"tick");
        assert_eq!(at("desk://../../etc/plan.pdf"), b"%PDF");
        assert!(at("If you see only part").ends_with(b"{\"total\":7}"));
        assert!(told.contains(&"{\"total\":7}"));
        assert!(
            told.iter()
                .any(|t| t.starts_with("A sound couldn't be read"))
        );

        assert!(matches!(
            &fitted.parts[..],
            [
                ToolPart::Sound { .. },
                ToolPart::File { .. },
                ToolPart::Link { .. },
                ToolPart::Structured { .. },
            ]
        ));
        assert!(fitted.text.len() < LOGGED + 100);
    }
}
