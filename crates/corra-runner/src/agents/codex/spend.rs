use std::collections::HashMap;

use corra_proto::{ModelUsage, Usage, UsageWindow};
use serde_json::Value;

use super::super::session::add_usage;

#[derive(Clone, Copy, Default, PartialEq)]
struct Counts {
    input: u64,
    cached: u64,
    written: u64,
    output: u64,
    reasoning: u64,
}

impl Counts {
    fn read(b: &Value) -> Counts {
        let n = |k: &str| b[k].as_u64().unwrap_or(0);
        Counts {
            input: n("inputTokens"),
            cached: n("cachedInputTokens"),
            written: n("cacheWriteInputTokens"),
            output: n("outputTokens"),
            reasoning: n("reasoningOutputTokens"),
        }
    }

    fn since(self, before: Counts) -> Counts {
        Counts {
            input: self.input.saturating_sub(before.input),
            cached: self.cached.saturating_sub(before.cached),
            written: self.written.saturating_sub(before.written),
            output: self.output.saturating_sub(before.output),
            reasoning: self.reasoning.saturating_sub(before.reasoning),
        }
    }

    fn usage(self, model: &str) -> Usage {
        let m = ModelUsage {
            model: model.to_string(),
            input_tokens: self
                .input
                .saturating_sub(self.cached)
                .saturating_sub(self.written),
            output_tokens: self.output,
            cache_read_tokens: self.cached,
            cache_write_tokens: self.written,
            cost_usd: None,
            reasoning_tokens: (self.reasoning > 0).then_some(self.reasoning),
        };
        Usage {
            input_tokens: m.input_tokens,
            output_tokens: m.output_tokens,
            cache_read_tokens: m.cache_read_tokens,
            cache_write_tokens: m.cache_write_tokens,
            cost_usd: None,
            duration_ms: None,
            reasoning_tokens: m.reasoning_tokens,
            models: if model.is_empty() { vec![] } else { vec![m] },
        }
    }
}

#[derive(Default)]
pub struct Meter {
    totals: HashMap<String, Counts>,
    spent: Usage,
}

impl Meter {
    pub fn read(&mut self, thread: &str, usage: &Value, model: &str, running: bool) {
        let total = Counts::read(&usage["total"]);
        let before = self.totals.insert(thread.to_string(), total);
        if !running {
            return;
        }
        let new = match before {
            Some(before) => total.since(before),
            None => Counts::read(&usage["last"]),
        };
        if new != Counts::default() {
            self.spent = add_usage(std::mem::take(&mut self.spent), new.usage(model));
        }
    }

    pub fn take(&mut self) -> Usage {
        std::mem::take(&mut self.spent)
    }
}

#[derive(Default)]
pub struct Limits(Vec<UsageWindow>);

impl Limits {
    pub fn read(&mut self, windows: &[UsageWindow], complete: bool) {
        if complete {
            self.0.clear();
        }
        for w in windows {
            match self.0.iter_mut().find(|k| k.key == w.key) {
                Some(known) => *known = w.clone(),
                None => self.0.push(w.clone()),
            }
        }
    }

    pub fn reset(&self) -> Option<i64> {
        self.0
            .iter()
            .filter(|w| w.blocked)
            .filter_map(|w| w.resets_at)
            .max()
    }
}
