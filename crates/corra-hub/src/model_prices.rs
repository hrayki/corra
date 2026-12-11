use std::collections::HashMap;
use std::fmt;
use std::io::{BufReader, Seek, Write};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde::de::{IgnoredAny, MapAccess, Visitor};

use crate::db::Db;

pub const MODELS_DEV: &str = "https://models.dev/api.json";
const PROVIDERS: [&str; 5] = ["anthropic", "openai", "google", "opencode", "opencode-go"];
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
    pub price: Price,
}

#[derive(Default)]
pub struct Prices {
    by_provider: HashMap<String, Vec<(String, Price)>>,
}

impl Prices {
    pub fn load(c: &Connection) -> rusqlite::Result<Prices> {
        let mut st = c.prepare(
            "SELECT provider, model, input, output, cache_read, cache_write FROM model_prices",
        )?;
        let mut prices = Prices::default();
        for row in st.query_map([], |r| {
            Ok(Listed {
                provider: r.get(0)?,
                model: r.get(1)?,
                price: Price {
                    input: r.get(2)?,
                    output: r.get(3)?,
                    cache_read: r.get(4)?,
                    cache_write: r.get(5)?,
                },
            })
        })? {
            let l = row?;
            prices
                .by_provider
                .entry(l.provider)
                .or_default()
                .push((l.model, l.price));
        }
        Ok(prices)
    }

    pub fn of(&self, model: &str) -> Option<Price> {
        let model = model.split('[').next().unwrap_or(model);
        if let Some((provider, rest)) = model.split_once('/') {
            if let Some(listed) = self.by_provider.get(provider) {
                return best(listed, rest);
            }
            return self.of(provider);
        }
        PROVIDERS
            .iter()
            .filter_map(|p| self.by_provider.get(*p))
            .find_map(|listed| best(listed, model))
    }
}

fn best(listed: &[(String, Price)], model: &str) -> Option<Price> {
    listed
        .iter()
        .filter(|(id, _)| names(model, id))
        .max_by_key(|(id, _)| id.len())
        .map(|(_, p)| *p)
}

fn names(model: &str, id: &str) -> bool {
    let Some(rest) = model.strip_prefix(id) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix('-') else {
        return rest.is_empty();
    };
    let first = rest.split('-').next().unwrap_or("");
    let dated = first.len() == 8 && first.bytes().all(|b| b.is_ascii_digit());
    dated || first.starts_with(|c: char| c.is_ascii_alphabetic())
}

pub async fn refresh(db: &Db, http: &reqwest::Client, now: i64) -> Result<bool> {
    let at: Option<i64> = db
        .read(|c| c.query_row("SELECT prices_at FROM hub", [], |r| r.get(0)))
        .await?;
    if at.is_some_and(|at| now - at < DAY_MS) {
        return Ok(false);
    }
    let listed = fetch(http, MODELS_DEV).await?;
    save(db, listed, now).await?;
    Ok(true)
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
    tokio::task::spawn_blocking(move || {
        file.rewind()?;
        let mut de = serde_json::Deserializer::from_reader(BufReader::new(file));
        let listed = serde::Deserializer::deserialize_map(&mut de, Wanted)?;
        anyhow::Ok(listed)
    })
    .await?
}

pub async fn save(db: &Db, listed: Vec<Listed>, now: i64) -> Result<()> {
    if listed.is_empty() {
        bail!("models.dev listed no prices for {}", PROVIDERS.join(", "));
    }
    db.write(move |c| {
        c.execute("DELETE FROM model_prices", [])?;
        {
            let mut put = c.prepare(
                "INSERT OR REPLACE INTO model_prices (provider, model, input, output, cache_read, cache_write)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for l in &listed {
                put.execute(params![
                    l.provider,
                    l.model,
                    l.price.input,
                    l.price.output,
                    l.price.cache_read,
                    l.price.cache_write
                ])?;
            }
        }
        c.execute("UPDATE hub SET prices_at = ?1", [now])?;
        anyhow::Ok(())
    })
    .await
}

struct Wanted;

#[derive(Deserialize)]
struct Provider {
    #[serde(default)]
    models: HashMap<String, Model>,
}

#[derive(Deserialize)]
struct Model {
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

    fn listed(provider: &str, model: &str, input: f64) -> (String, (String, Price)) {
        (
            provider.into(),
            (
                model.into(),
                Price {
                    input,
                    output: input * 5.0,
                    cache_read: input / 10.0,
                    cache_write: input * 1.25,
                },
            ),
        )
    }

    #[test]
    fn a_model_gets_its_own_price_and_not_a_neighbours() {
        let mut prices = Prices::default();
        for (p, l) in [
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
            prices.by_provider.entry(p).or_default().push(l);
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
}
