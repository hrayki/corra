#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

const fn per_mtok(input: f64, output: f64, cache_read: f64, cache_write: f64) -> Price {
    Price {
        input,
        output,
        cache_read,
        cache_write,
    }
}

const PRICES: &[(&str, Price)] = &[
    ("claude-fable-5-2", per_mtok(8.0, 40.0, 0.20, 10.0)),
    ("claude-mythos-5-2", per_mtok(8.0, 40.0, 0.20, 10.0)),
    ("claude-fable-5-1", per_mtok(10.0, 50.0, 0.25, 12.5)),
    ("claude-mythos-5-1", per_mtok(10.0, 50.0, 0.25, 12.5)),
    ("claude-fable-5", per_mtok(10.0, 50.0, 1.0, 12.5)),
    ("claude-mythos-5", per_mtok(10.0, 50.0, 1.0, 12.5)),
    ("claude-opus-5-5", per_mtok(4.0, 20.0, 0.20, 5.0)),
    ("claude-opus-5", per_mtok(5.0, 25.0, 0.50, 6.25)),
    ("claude-opus-4-8", per_mtok(5.0, 25.0, 0.50, 6.25)),
    ("claude-opus-4-7", per_mtok(5.0, 25.0, 0.50, 6.25)),
    ("claude-opus-4-6", per_mtok(5.0, 25.0, 0.50, 6.25)),
    ("claude-opus-4-5", per_mtok(5.0, 25.0, 0.50, 6.25)),
    ("claude-sonnet-5-5", per_mtok(2.0, 10.0, 0.10, 2.5)),
    ("claude-sonnet-5", per_mtok(2.0, 10.0, 0.20, 2.5)),
    ("claude-sonnet-4-6", per_mtok(3.0, 15.0, 0.30, 3.75)),
    ("claude-sonnet-4-5", per_mtok(3.0, 15.0, 0.30, 3.75)),
    ("claude-haiku-5-5", per_mtok(0.10, 0.50, 0.01, 0.125)),
    ("claude-haiku-4-5", per_mtok(1.0, 5.0, 0.10, 1.25)),
    ("gemini-4-carbon", per_mtok(4.0, 20.0, 0.20, 4.0)),
    ("gemini-4-argon", per_mtok(4.0, 20.0, 0.20, 4.0)),
    ("gemini-4-neon", per_mtok(3.0, 15.0, 0.15, 3.0)),
    ("gemini-4-hydrogen", per_mtok(1.5, 7.5, 0.075, 1.5)),
    ("gemini-3.8-flash", per_mtok(0.75, 3.75, 0.075, 0.75)),
    ("gemini-3.6-flash", per_mtok(0.75, 3.75, 0.075, 0.75)),
    ("gemini-3.1-pro", per_mtok(2.0, 12.0, 0.20, 2.0)),
];

pub fn price_of(model: &str) -> Option<Price> {
    let model = model.split('[').next().unwrap_or(model);
    PRICES
        .iter()
        .find(|(id, _)| names(model, id))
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

impl Price {
    pub fn cost(&self, input: u64, output: u64, cache_read: u64, cache_write: u64) -> f64 {
        (input as f64 * self.input
            + output as f64 * self.output
            + cache_read as f64 * self.cache_read
            + cache_write as f64 * self.cache_write)
            / 1_000_000.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_gets_its_own_price_and_not_a_neighbours() {
        assert_eq!(price_of("claude-opus-5-5").unwrap().input, 4.0);
        assert_eq!(price_of("claude-opus-5").unwrap().input, 5.0);
        assert_eq!(price_of("claude-haiku-4-5-20251001").unwrap().input, 1.0);
        assert_eq!(price_of("claude-opus-4-6[1m]").unwrap().input, 5.0);
        assert_eq!(price_of("gemini-4-neon-high").unwrap().input, 3.0);
        assert_eq!(price_of("gemini-3.1-pro-preview").unwrap().input, 2.0);
        assert_eq!(price_of("claude-opus-5-7"), None);
        assert_eq!(price_of("claude-fable-5-3"), None);
        assert_eq!(price_of("gpt-oss-120b-medium"), None);
        assert_eq!(price_of("opus"), None);
    }
}
