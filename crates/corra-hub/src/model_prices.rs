use std::collections::HashMap;
use std::fmt;
use std::io::{BufReader, Seek, Write};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde::de::{IgnoredAny, MapAccess, Visitor};

pub const MODELS_DEV: &str = "https://models.dev/api.json";
const PROVIDERS: [&str; 5] = ["anthropic", "openai", "google", "opencode", "opencode-go"];
pub const SEED: &str = "corra-seed";
const MAX_BYTES: u64 = 64 << 20;
const DAY_MS: i64 = 24 * 3600 * 1000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

impl Price {
    pub fn cost(&self, input: u64, output: u64, cache_read: u64, cache_write: u64) -> f64 {
        (input as f64 * self.input
            + output as f64 * self.output
            + cache_read as f64 * self.cache_read
            + cache_write as f64 * self.cache_write)
            / 1_000_000.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub provider: String,
    pub model: String,
    pub name: Option<String>,
    pub price: Price,
}

struct Entry {
    id: String,
    name: Option<String>,
    price: Price,
}

#[derive(Default)]
pub struct Prices {
    by_provider: HashMap<String, Vec<Entry>>,
}

impl Prices {
    pub fn load(c: &Connection) -> rusqlite::Result<Prices> {
        let mut st = c.prepare(
            "SELECT provider, model, name, input, output, cache_read, cache_write FROM model_prices",
        )?;
        let mut prices = Prices::default();
        for row in st.query_map([], |r| {
            Ok(Listed {
                provider: r.get(0)?,
                model: r.get(1)?,
                name: r.get(2)?,
                price: Price {
                    input: r.get(3)?,
                    output: r.get(4)?,
                    cache_read: r.get(5)?,
                    cache_write: r.get(6)?,
                },
            })
        })? {
            prices.add(row?);
        }
        Ok(prices)
    }

    fn add(&mut self, l: Listed) {
        self.by_provider.entry(l.provider).or_default().push(Entry {
            id: l.model,
            name: l.name,
            price: l.price,
        });
    }

    pub fn of(&self, model: &str) -> Option<Price> {
        self.find(model).map(|(e, _)| e.price)
    }

    pub fn name(&self, model: &str) -> Option<String> {
        let (e, end) = self.find(model)?;
        let name = e.name.as_deref()?;
        let variant: Vec<&str> = model[end..]
            .split(['-', '/', '[', ']'])
            .filter(|w| !w.is_empty() && !dated(w))
            .collect();
        Some(if variant.is_empty() {
            name.to_owned()
        } else {
            format!("{name} ({})", variant.join(" "))
        })
    }

    fn find(&self, model: &str) -> Option<(&Entry, usize)> {
        let model = model.split('[').next().unwrap_or(model);
        if let Some((provider, rest)) = model.split_once('/') {
            if let Some(listed) = self.by_provider.get(provider) {
                return best(listed, rest).map(|e| (e, provider.len() + 1 + e.id.len()));
            }
            return self.find(provider);
        }
        PROVIDERS
            .iter()
            .chain([&SEED])
            .filter_map(|p| self.by_provider.get(*p))
            .find_map(|listed| best(listed, model))
            .map(|e| (e, e.id.len()))
    }
}

fn best<'a>(listed: &'a [Entry], model: &str) -> Option<&'a Entry> {
    listed
        .iter()
        .filter(|e| names(model, &e.id))
        .max_by_key(|e| e.id.len())
}

fn dated(word: &str) -> bool {
    word.len() == 8 && word.bytes().all(|b| b.is_ascii_digit())
}

fn names(model: &str, id: &str) -> bool {
    let Some(rest) = model.strip_prefix(id) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix('-').or_else(|| rest.strip_prefix('/')) else {
        return rest.is_empty();
    };
    let first = rest.split(['-', '/']).next().unwrap_or("");
    dated(first) || first.starts_with(|c: char| c.is_ascii_alphabetic())
}

pub fn due(c: &Connection, now: i64) -> rusqlite::Result<bool> {
    let at: Option<i64> = c.query_row("SELECT prices_at FROM hub", [], |r| r.get(0))?;
    Ok(at.is_none_or(|at| now - at >= DAY_MS))
}

pub async fn fetch(http: &reqwest::Client, url: &str) -> Result<Vec<Listed>> {
    let mut resp = http
        .get(url)
        .timeout(std::time::Duration::from_secs(120))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .with_context(|| format!("fetching {url}"))?;
    let mut file = tempfile::tempfile()?;
    let mut size = 0u64;
    while let Some(chunk) = resp.chunk().await? {
        size += chunk.len() as u64;
        if size > MAX_BYTES {
            bail!("{url} is over {} MB", MAX_BYTES >> 20);
        }
        file.write_all(&chunk)?;
    }
    let listed = tokio::task::spawn_blocking(move || {
        file.rewind()?;
        let mut de = serde_json::Deserializer::from_reader(BufReader::new(file));
        let listed = serde::Deserializer::deserialize_map(&mut de, Wanted)?;
        anyhow::Ok(listed)
    })
    .await??;
    if listed.is_empty() {
        bail!("{url} listed no prices for {}", PROVIDERS.join(", "));
    }
    Ok(listed)
}

pub fn save(c: &Connection, listed: &[Listed], now: i64) -> rusqlite::Result<()> {
    c.execute("DELETE FROM model_prices WHERE provider != ?1", [SEED])?;
    let mut put = c.prepare(
        "INSERT OR REPLACE INTO model_prices (provider, model, name, input, output, cache_read, cache_write)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for l in listed {
        put.execute(params![
            l.provider,
            l.model,
            l.name,
            l.price.input,
            l.price.output,
            l.price.cache_read,
            l.price.cache_write
        ])?;
    }
    c.execute("UPDATE hub SET prices_at = ?1", [now])?;
    estimate_unpriced(c)?;
    reprice_opencode(c)?;
    Ok(())
}

pub fn estimate_unpriced(c: &Connection) -> rusqlite::Result<usize> {
    let prices = Prices::load(c)?;
    let models: Vec<String> = c
        .prepare("SELECT DISTINCT model FROM usage_turns WHERE cost_usd IS NULL AND estimate_usd IS NULL")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut put = c.prepare(
        "UPDATE usage_turns
            SET estimate_usd = (input_tokens * ?1 + (CASE WHEN agent = 'opencode' THEN output_tokens + reasoning_tokens ELSE output_tokens END) * ?2 + cache_read_tokens * ?3 + cache_write_tokens * ?4) / 1000000.0
          WHERE model = ?5 AND cost_usd IS NULL AND estimate_usd IS NULL",
    )?;
    let mut n = 0;
    for model in models {
        if let Some(p) = prices.of(&model) {
            n += put.execute(params![
                p.input,
                p.output,
                p.cache_read,
                p.cache_write,
                model
            ])?;
        }
    }
    Ok(n)
}

pub fn reprice_opencode(c: &Connection) -> rusqlite::Result<usize> {
    let prices = Prices::load(c)?;
    let models: Vec<String> = c
        .prepare(
            "SELECT DISTINCT model FROM usage_turns WHERE agent = 'opencode'
              AND input_tokens + output_tokens + reasoning_tokens + cache_read_tokens + cache_write_tokens > 0",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut put = c.prepare(
        "UPDATE usage_turns
            SET cost_usd = NULL,
                estimate_usd = (input_tokens * ?1 + (output_tokens + reasoning_tokens) * ?2 + cache_read_tokens * ?3 + cache_write_tokens * ?4) / 1000000.0
          WHERE model = ?5 AND agent = 'opencode'
            AND input_tokens + output_tokens + reasoning_tokens + cache_read_tokens + cache_write_tokens > 0
            AND COALESCE(cost_usd, estimate_usd, 0) * 4 < (input_tokens * ?1 + (output_tokens + reasoning_tokens) * ?2 + cache_read_tokens * ?3 + cache_write_tokens * ?4) / 1000000.0",
    )?;
    let mut n = 0;
    for model in models {
        if let Some(p) = prices.of(&model) {
            n += put.execute(params![
                p.input,
                p.output,
                p.cache_read,
                p.cache_write,
                model
            ])?;
        }
    }
    Ok(n)
}

struct Wanted;

#[derive(Deserialize)]
struct Provider {
    #[serde(default)]
    models: HashMap<String, Model>,
}

#[derive(Deserialize)]
struct Model {
    name: Option<String>,
    cost: Option<Cost>,
}

#[derive(Deserialize)]
struct Cost {
    input: Option<f64>,
    output: Option<f64>,
    cache_read: Option<f64>,
    cache_write: Option<f64>,
}

impl<'de> Visitor<'de> for Wanted {
    type Value = Vec<Listed>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("models.dev's providers")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Vec<Listed>, A::Error> {
        let mut out = Vec::new();
        while let Some(provider) = map.next_key::<String>()? {
            if !PROVIDERS.contains(&provider.as_str()) {
                map.next_value::<IgnoredAny>()?;
                continue;
            }
            for (model, m) in map.next_value::<Provider>()?.models {
                let Some(Cost {
                    input: Some(input),
                    output: Some(output),
                    cache_read,
                    cache_write,
                }) = m.cost
                else {
                    continue;
                };
                out.push(Listed {
                    provider: provider.clone(),
                    model,
                    name: m.name.filter(|n| !n.trim().is_empty()),
                    price: Price {
                        input,
                        output,
                        cache_read: cache_read.unwrap_or(input),
                        cache_write: cache_write.unwrap_or(input),
                    },
                });
            }
        }
        out.sort_by(|a, b| (&a.provider, &a.model).cmp(&(&b.provider, &b.model)));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(provider: &str, model: &str, input: f64) -> Listed {
        Listed {
            provider: provider.into(),
            model: model.into(),
            name: None,
            price: Price {
                input,
                output: input * 5.0,
                cache_read: input / 10.0,
                cache_write: input * 1.25,
            },
        }
    }

    #[test]
    fn a_model_gets_its_own_price_and_not_a_neighbours() {
        let mut prices = Prices::default();
        for l in [
            listed("anthropic", "claude-opus-5-5", 4.0),
            listed("anthropic", "claude-opus-5", 5.0),
            listed("anthropic", "claude-haiku-4-5", 1.0),
            listed("anthropic", "claude-opus-4-6", 5.0),
            listed("google", "gemini-4-neon", 3.0),
            listed("google", "gemini-3.1-pro", 2.0),
            listed("openai", "gpt-6.2-sol", 2.5),
            listed("openai", "gpt-6.2", 1.5),
            listed("opencode", "big-pickle", 0.0),
            listed("opencode", "claude-opus-5-5", 9.0),
        ] {
            prices.add(l);
        }
        let input = |m: &str| prices.of(m).map(|p| p.input);
        assert_eq!(input("claude-opus-5-5"), Some(4.0));
        assert_eq!(input("claude-opus-5"), Some(5.0));
        assert_eq!(input("claude-haiku-4-5-20251001"), Some(1.0));
        assert_eq!(input("claude-opus-4-6[1m]"), Some(5.0));
        assert_eq!(input("gemini-4-neon-high"), Some(3.0));
        assert_eq!(input("gemini-3.1-pro-preview"), Some(2.0));
        assert_eq!(input("gpt-6.2-sol"), Some(2.5));
        assert_eq!(input("gpt-6.2-sol/high"), Some(2.5));
        assert_eq!(input("opencode/big-pickle"), Some(0.0));
        assert_eq!(input("opencode/claude-opus-5-5"), Some(9.0));
        assert_eq!(input("anthropic/claude-opus-5-5"), Some(4.0));
        assert_eq!(input("claude-opus-5-7"), None);
        assert_eq!(input("claude-fable-5-3"), None);
        assert_eq!(input("gpt-oss-120b-medium"), None);
        assert_eq!(input("opus"), None);
        assert_eq!(input("opencode/gone-model"), None);
    }

    #[test]
    fn a_model_named_with_its_variant_after_a_slash_gets_its_providers_price() {
        let mut prices = Prices::default();
        for l in [
            listed("opencode-go", "deepseek-v4.1-flash", 0.15),
            listed("openai", "gpt-6.2-sol", 2.5),
        ] {
            prices.add(l);
        }
        let input = |m: &str| prices.of(m).map(|p| p.input);
        assert_eq!(input("opencode-go/deepseek-v4.1-flash"), Some(0.15));
        assert_eq!(input("opencode-go/deepseek-v4.1-flash/max"), Some(0.15));
        assert_eq!(input("openai/gpt-6.2-sol/high"), Some(2.5));
    }

    #[test]
    fn opencode_go_prices_are_read_as_models_dev_lists_them() {
        let doc = r#"{
            "opencode-go": { "models": {
                "deepseek-v4.1-flash": { "name": "DeepSeek V4.1 Flash 1214", "cost": { "input": 0.15, "output": 0.6, "cache_read": 0.003 } },
                "muse-ember-1.1-free": { "name": "Muse Ember 1.1 Free", "cost": { "input": 0, "output": 0, "cache_read": 0 } } } }
        }"#;
        let mut de = serde_json::Deserializer::from_str(doc);
        let got = serde::Deserializer::deserialize_map(&mut de, Wanted).unwrap();
        assert_eq!(
            got,
            [
                Listed {
                    provider: "opencode-go".into(),
                    model: "deepseek-v4.1-flash".into(),
                    name: Some("DeepSeek V4.1 Flash 1214".into()),
                    price: Price {
                        input: 0.15,
                        output: 0.6,
                        cache_read: 0.003,
                        cache_write: 0.15
                    },
                },
                Listed {
                    provider: "opencode-go".into(),
                    model: "muse-ember-1.1-free".into(),
                    name: Some("Muse Ember 1.1 Free".into()),
                    price: Price {
                        input: 0.0,
                        output: 0.0,
                        cache_read: 0.0,
                        cache_write: 0.0
                    },
                },
            ]
        );
    }

    #[test]
    fn only_the_providers_corra_runs_are_read_and_missing_cache_prices_fall_back_to_input() {
        let doc = r#"{
            "huge": { "models": { "x": { "cost": { "input": 1, "output": 2 }, "limit": { "context": 9 } } } },
            "openai": { "id": "openai", "env": ["OPENAI_API_KEY"], "models": {
                "gpt-6.2-sol": { "name": "GPT", "cost": { "input": 2, "output": 10, "cache_read": 0.2,
                    "tiers": [{ "input": 4, "tier": { "type": "context", "size": 272000 } }] }, "limit": { "context": 1 } },
                "free-later": { "name": "no price" },
                "embed": { "cost": { "input": 0.1 } } } },
            "google": { "models": { "gemini-4-neon": { "cost": { "input": 3, "output": 15, "cache_read": 0.15, "input_audio": 3 } } } }
        }"#;
        let mut de = serde_json::Deserializer::from_str(doc);
        let got = serde::Deserializer::deserialize_map(&mut de, Wanted).unwrap();
        assert_eq!(
            got,
            [
                Listed {
                    provider: "google".into(),
                    model: "gemini-4-neon".into(),
                    name: None,
                    price: Price {
                        input: 3.0,
                        output: 15.0,
                        cache_read: 0.15,
                        cache_write: 3.0
                    },
                },
                Listed {
                    provider: "openai".into(),
                    model: "gpt-6.2-sol".into(),
                    name: Some("GPT".into()),
                    price: Price {
                        input: 2.0,
                        output: 10.0,
                        cache_read: 0.2,
                        cache_write: 2.0
                    },
                },
            ]
        );
    }

    #[test]
    fn a_model_is_named_as_models_dev_names_it_with_its_variant_kept() {
        let mut prices = Prices::default();
        let named = |provider: &str, model: &str, name: &str| Listed {
            name: Some(name.into()),
            ..listed(provider, model, 1.0)
        };
        for l in [
            named("anthropic", "claude-opus-5-5", "Claude Opus 5.5"),
            named("anthropic", "claude-haiku-4-5", "Claude Haiku 4.5 (latest)"),
            named("anthropic", "claude-haiku-4-5-20251001", "Claude Haiku 4.5"),
            named("anthropic", "claude-opus-4-6", "Claude Opus 4.6"),
            named("openai", "gpt-6-sol", "GPT-6 Sol"),
            named("google", "gemini-4-neon", "Gemini 4 Neon"),
            named("opencode-go", "kimi-k3", "Kimi K3"),
            listed(SEED, "claude-fable-5-2", 8.0),
        ] {
            prices.add(l);
        }
        let name = |m: &str| prices.name(m);
        assert_eq!(name("claude-opus-5-5").as_deref(), Some("Claude Opus 5.5"));
        assert_eq!(
            name("claude-haiku-4-5-20251001").as_deref(),
            Some("Claude Haiku 4.5")
        );
        assert_eq!(
            name("claude-haiku-4-5").as_deref(),
            Some("Claude Haiku 4.5 (latest)")
        );
        assert_eq!(
            name("claude-opus-4-6[1m]").as_deref(),
            Some("Claude Opus 4.6 (1m)")
        );
        assert_eq!(name("gpt-6-sol").as_deref(), Some("GPT-6 Sol"));
        assert_eq!(name("gpt-6-sol/high").as_deref(), Some("GPT-6 Sol (high)"));
        assert_eq!(
            name("gemini-4-neon-high").as_deref(),
            Some("Gemini 4 Neon (high)")
        );
        assert_eq!(name("opencode-go/kimi-k3").as_deref(), Some("Kimi K3"));
        assert_eq!(name("claude-fable-5-2"), None);
        assert_eq!(name("lmstudio/qwen3-coder-30b"), None);
        assert_eq!(name("unknown"), None);
    }
}
