use std::collections::HashMap;

const LONGEST: usize = 4;
const LEAST: usize = 4;
const SYMBOLS: [&str; 6] = ["slash", "dot", "dash", "hyphen", "underscore", "colon"];
const EVERYDAY: &str = include_str!("everyday.txt");

pub struct Names {
    known: HashMap<String, String>,
    everyday: std::collections::HashSet<&'static str>,
}

fn squeezed(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn plain_word(name: &str) -> bool {
    name.chars().all(|c| c.is_lowercase()) || name.chars().all(|c| c.is_uppercase())
}

fn spoken_symbol(word: &str) -> bool {
    SYMBOLS.iter().any(|s| word.eq_ignore_ascii_case(s))
}

struct Word<'a> {
    text: &'a str,
    after: &'a str,
}

fn split(word: &str) -> Word<'_> {
    let end = word
        .trim_end_matches([',', '.', '?', '!', ';', ':', ')', '"'])
        .len();
    Word {
        text: &word[..end],
        after: &word[end..],
    }
}

impl Names {
    pub fn new<S: AsRef<str>>(names: impl IntoIterator<Item = S>) -> Names {
        let mut known = HashMap::new();
        for name in names {
            let name = name.as_ref().trim();
            let key = squeezed(name);
            if key.chars().count() >= LEAST && !name.contains(char::is_whitespace) {
                known.entry(key).or_insert_with(|| name.to_string());
            }
        }
        Names {
            known,
            everyday: EVERYDAY.lines().collect(),
        }
    }

    fn named(&self, words: &[Word]) -> Option<&str> {
        let symbols = words.iter().filter(|w| spoken_symbol(w.text)).count();
        if symbols == words.len()
            || words
                .first()
                .is_none_or(|w| spoken_symbol(w.text) && !w.text.eq_ignore_ascii_case("dot"))
        {
            return None;
        }
        let key: String = words
            .iter()
            .filter(|w| !spoken_symbol(w.text))
            .map(|w| squeezed(w.text))
            .collect();
        let name = self.known.get(&key)?;
        let everyday = |w: &Word| self.everyday.contains(squeezed(w.text).as_str());
        let ordinary = if words.len() == 1 {
            everyday(&words[0])
                || plain_word(name) && !words[0].text.chars().all(|c| c.is_uppercase())
        } else {
            symbols == 0 && (plain_word(name) || words.iter().all(everyday))
        };
        (!ordinary).then_some(name)
    }

    pub fn fix(&self, text: &str) -> String {
        if self.known.is_empty() {
            return text.to_string();
        }
        let words: Vec<Word> = text.split_whitespace().map(split).collect();
        let mut out: Vec<String> = Vec::with_capacity(words.len());
        let mut at = 0;
        while at < words.len() {
            let joined = words[at..]
                .iter()
                .take(LONGEST)
                .position(|w| !w.after.is_empty())
                .map_or(LONGEST, |i| i + 1)
                .min(words.len() - at);
            let found = (1..=joined).rev().find_map(|n| {
                self.named(&words[at..at + n])
                    .map(|name| (n, format!("{name}{}", words[at + n - 1].after)))
            });
            let (n, word) =
                found.unwrap_or_else(|| (1, format!("{}{}", words[at].text, words[at].after)));
            out.push(word);
            at += n;
        }
        out.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Names {
        Names::new([
            "fix/login",
            "OrbitCache",
            "OrbitStore",
            "Dockerfile",
            "Cargo.toml",
            "README.md",
            "auth.ts",
            "Makefile",
            "WebSocket",
            "backup",
            "setup",
            "login",
            "pnpm",
            "nginx",
            "main",
            "main.rs",
            "dev-hub",
            "corra_runner",
            ".env.local",
            "Button",
            "This",
            "LICENSE",
        ])
    }

    #[test]
    fn names_come_out_as_the_project_spells_them() {
        for (heard, meant) in [
            (
                "Switch to the fix slash login branch and check auth.ts.",
                "Switch to the fix/login branch and check auth.ts.",
            ),
            (
                "Rename the Orbit cache package to Orbit Store, please.",
                "Rename the OrbitCache package to OrbitStore, please.",
            ),
            (
                "Remove the fallback in Docker file.",
                "Remove the fallback in Dockerfile.",
            ),
            (
                "Open cargo.toml, then readme.md.",
                "Open Cargo.toml, then README.md.",
            ),
            (
                "Look at auth dot ts and main dot RS.",
                "Look at auth.ts and main.rs.",
            ),
            ("Run PNPM install.", "Run pnpm install."),
            ("Add a web socket test.", "Add a WebSocket test."),
            (
                "Start dev dash hub and corra underscore runner.",
                "Start dev-hub and corra_runner.",
            ),
        ] {
            assert_eq!(names().fix(heard), meant);
        }
    }

    #[test]
    fn ordinary_words_are_left_alone() {
        for said in [
            "Set up the server and back up the data, then log in.",
            "The main thing is this button.",
            "Make file changes in the main branch.",
            "Nginx is fine. Login works.",
            "A slash, a dot. Slash that. Dot.",
            "Orbit, cache and store.",
            "It has an MIT license.",
            "",
        ] {
            assert_eq!(names().fix(said), said);
        }
    }
}
