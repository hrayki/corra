use serde::{Deserialize, Serialize};

#[cfg(feature = "ts")]
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ImageRef {
    pub media_type: String,
    pub sha256: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub thumb: Option<Thumb>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Thumb {
    pub media_type: String,
    pub sha256: String,
    pub size: u64,
}

impl ImageRef {
    pub fn blobs(&self) -> Vec<(String, u64)> {
        let mut out = vec![(self.sha256.clone(), self.size)];
        if let Some(t) = &self.thumb {
            out.push((t.sha256.clone(), t.size));
        }
        out
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ImageLimits {
    pub formats: Vec<String>,
    pub long_edge: u32,
    pub tokens: u32,
    pub pixels_per_token: u32,
    pub image_bytes: u64,
    pub per_request: u32,
    pub request_bytes: u64,
    pub window: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ModelImages {
    pub models: Vec<String>,
    pub limits: ImageLimits,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct AgentImages {
    pub limits: ImageLimits,
    #[serde(default)]
    pub models: Vec<ModelImages>,
}

impl AgentImages {
    pub fn of(&self, model: Option<&str>) -> &ImageLimits {
        model
            .and_then(|m| {
                self.models
                    .iter()
                    .find(|g| g.models.iter().any(|p| m.starts_with(p.as_str())))
            })
            .map_or(&self.limits, |g| &g.limits)
    }
}

const MB: u64 = 1_000_000;
const MIB: u64 = 1 << 20;

fn media(types: &[&str]) -> Vec<String> {
    types.iter().map(|t| format!("image/{t}")).collect()
}

impl ImageLimits {
    pub fn tokens_for(&self, width: u32, height: u32) -> u64 {
        if self.pixels_per_token == 0 {
            return self.tokens.into();
        }
        let pixels = u64::from(width) * u64::from(height);
        pixels
            .div_ceil(self.pixels_per_token.into())
            .min(self.tokens.into())
    }

    pub fn max_pixels(&self) -> u64 {
        if self.pixels_per_token == 0 {
            return u64::from(self.long_edge) * u64::from(self.long_edge);
        }
        u64::from(self.tokens) * u64::from(self.pixels_per_token)
    }

    pub fn reads(&self, media_type: &str) -> bool {
        self.formats.iter().any(|f| f == media_type)
    }
}

pub(crate) fn claude() -> AgentImages {
    let current = ImageLimits {
        formats: media(&["jpeg", "png", "gif", "webp"]),
        long_edge: 2576,
        tokens: 4784,
        pixels_per_token: 750,
        image_bytes: 10 * MB,
        per_request: 600,
        request_bytes: 128 * MB,
        window: 1_000_000,
    };
    let older = ImageLimits {
        long_edge: 1568,
        tokens: 1568,
        ..current.clone()
    };
    let small = ImageLimits {
        per_request: 100,
        window: 200_000,
        ..older.clone()
    };
    let names = |ns: &[&str]| ns.iter().map(|n| n.to_string()).collect();
    AgentImages {
        limits: current,
        models: vec![
            ModelImages {
                models: names(&["claude-opus-4-6", "claude-sonnet-4-6"]),
                limits: older,
            },
            ModelImages {
                models: names(&[
                    "claude-haiku-4-5",
                    "claude-sonnet-4-5",
                    "claude-opus-4-5",
                    "claude-opus-4-1",
                    "claude-opus-4-0",
                    "claude-sonnet-4-0",
                    "claude-opus-4-2",
                    "claude-sonnet-4-2",
                    "claude-3",
                ]),
                limits: small,
            },
        ],
    }
}

pub(crate) fn codex() -> AgentImages {
    AgentImages {
        limits: ImageLimits {
            formats: media(&["png", "jpeg", "webp", "gif"]),
            long_edge: 2048,
            tokens: 3000,
            pixels_per_token: 853,
            image_bytes: 20 * MB,
            per_request: 1500,
            request_bytes: 512 * MB,
            window: 272_000,
        },
        models: vec![],
    }
}

pub(crate) fn antigravity() -> AgentImages {
    AgentImages {
        limits: ImageLimits {
            formats: media(&["png", "jpeg", "webp"]),
            long_edge: 2000,
            tokens: 1120,
            pixels_per_token: 0,
            image_bytes: 10 * MIB,
            per_request: 3600,
            request_bytes: 50 * MIB,
            window: 1_000_000,
        },
        models: vec![],
    }
}

pub(crate) fn opencode() -> AgentImages {
    AgentImages {
        limits: ImageLimits {
            formats: media(&["png", "jpeg", "gif", "webp"]),
            long_edge: 2000,
            tokens: 4784,
            pixels_per_token: 750,
            image_bytes: 5 * MIB,
            per_request: 100,
            request_bytes: 25 * MIB,
            window: 200_000,
        },
        models: vec![],
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct HeldImages {
    pub all: ImageTally,
    pub newest: ImageTally,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(TS))]
#[cfg_attr(feature = "ts", ts(export))]
pub struct ImageTally {
    pub count: u32,
    pub bytes: u64,
    pub tokens: u64,
}

impl ImageTally {
    pub fn add(&mut self, image: &ImageRef, limits: &ImageLimits) {
        self.count += 1;
        self.bytes += image.size.div_ceil(3) * 4;
        self.tokens += match (image.width, image.height) {
            (Some(w), Some(h)) => limits.tokens_for(w, h),
            _ => limits.tokens.into(),
        };
    }
}

impl HeldImages {
    pub fn add(&mut self, image: &ImageRef, limits: &ImageLimits) {
        self.all.add(image, limits);
    }

    pub fn message(&mut self, images: &[&ImageRef], limits: &ImageLimits) {
        self.newest = ImageTally::default();
        for image in images {
            self.newest.add(image, limits);
            self.all.add(image, limits);
        }
    }

    pub fn compacted(&mut self) {
        self.all = self.newest;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_follow_each_agents_rule() {
        let claude = claude();
        assert_eq!(claude.of(None).tokens_for(1000, 750), 1000);
        assert_eq!(
            claude.of(Some("claude-haiku-5-5")).tokens_for(2576, 2576),
            4784
        );
        assert_eq!(
            claude
                .of(Some("claude-opus-4-6[1m]"))
                .tokens_for(1568, 1568),
            1568
        );
        assert_eq!(claude.of(Some("claude-haiku-4-5")).per_request, 100);
        let gemini = antigravity().limits;
        assert_eq!(gemini.tokens_for(10, 10), 1120);
        assert_eq!(gemini.tokens_for(2000, 1500), 1120);
    }
}
