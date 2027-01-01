use std::collections::BTreeMap;

use serde_json::{Value, json};

const TICKS_PER_DOLLAR: f64 = 1e10;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Counts {
    input: u64,
    output: u64,
    cached: u64,
    written: u64,
    thought: u64,
    ticks: u64,
}

pub struct Spent(BTreeMap<String, Counts>);

pub fn spent_of(result: &Value) -> Spent {
    let models = result["usage"]["modelUsage"].as_object();
    let counts = |u: &Value| {
        let n = |k: &str| u[k].as_u64().unwrap_or(0);
        Counts {
            input: n("inputTokens").saturating_sub(n("cachedReadTokens")),
            output: n("outputTokens"),
            cached: n("cachedReadTokens"),
            written: n("cacheCreationTokens"),
            thought: n("reasoningTokens"),
            ticks: n("costUsdTicks"),
        }
    };
    Spent(
        models
            .into_iter()
            .flatten()
            .map(|(model, u)| (model.clone(), counts(u)))
            .collect(),
    )
}

impl Counts {
    fn since(self, before: Counts) -> Counts {
        Counts {
            input: self.input.saturating_sub(before.input),
            output: self.output.saturating_sub(before.output),
            cached: self.cached.saturating_sub(before.cached),
            written: self.written.saturating_sub(before.written),
            thought: self.thought.saturating_sub(before.thought),
            ticks: self.ticks.saturating_sub(before.ticks),
        }
    }

    fn told(self) -> Value {
        let mut out = json!({
            "inputTokens": self.input,
            "outputTokens": self.output,
            "cachedReadTokens": self.cached,
            "cachedWriteTokens": self.written,
            "thoughtTokens": self.thought,
        });
        if self.ticks > 0 {
            out["costUsd"] = json!(self.ticks as f64 / TICKS_PER_DOLLAR);
        }
        out
    }
}

impl Spent {
    pub fn new() -> Spent {
        Spent(BTreeMap::new())
    }

    pub fn since(&self, before: &Spent) -> Value {
        let mut all = Counts::default();
        let mut models = serde_json::Map::new();
        for (model, now) in &self.0 {
            let spent = now.since(before.0.get(model).copied().unwrap_or_default());
            if spent == Counts::default() {
                continue;
            }
            all.input += spent.input;
            all.output += spent.output;
            all.cached += spent.cached;
            all.written += spent.written;
            all.thought += spent.thought;
            all.ticks += spent.ticks;
            models.insert(model.clone(), spent.told());
        }
        let mut out = all.told();
        out["models"] = Value::Object(models);
        out
    }
}
