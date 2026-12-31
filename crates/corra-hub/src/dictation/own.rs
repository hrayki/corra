use std::collections::{HashMap, HashSet};

use super::english;
use super::sound::{Sound, apart};

const LONGEST_TYPED: usize = 2000;
const LONGEST: usize = 24;
const SHORTEST: usize = 3;
const SHORTEST_BY_SOUND: usize = 4;
const LEAST_SAID: u32 = 3;
const LEAST_CAPITALS: u32 = 5;
const MISHEARD: u32 = 10;
const MOST: usize = 200;
const MOST_TOLD: usize = 50;
const RECITED: usize = 3;

const GENERIC: [&str; 24] = [
    "api", "app", "apps", "backend", "client", "cli", "config", "demo", "desktop", "dev", "docs",
    "dotfiles", "frontend", "infra", "lib", "mobile", "repo", "scripts", "search", "server",
    "site", "test", "web", "website",
];

struct Word<'a> {
    text: &'a str,
    first: bool,
}

fn words(text: &str) -> Vec<Word<'_>> {
    let mut out = vec![];
    let mut code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            code = !code;
        }
        if code || line.trim_start().starts_with('#') {
            continue;
        }
        let mut first = true;
        for raw in line.split_whitespace() {
            let start = first || raw.starts_with(['*', '|', '"', '“', '(', '[']);
            let bare = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '`');
            let text = bare.strip_suffix("'s").or(bare.strip_suffix("’s"));
            let text = text.unwrap_or(bare);
            if text.chars().all(char::is_alphabetic) && !text.is_empty() {
                out.push(Word { text, first: start });
            }
            first = text.is_empty() || raw.ends_with(['.', '!', '?', ':', ';', '|', '*']);
        }
    }
    out
}

fn mostly_english(words: &[Word], folded: &[String]) -> bool {
    !words.is_empty() && english::mostly(folded.iter().map(String::as_str))
}

#[derive(Default)]
struct Seen {
    typed: u32,
    said: u32,
    forms: HashMap<String, u32>,
    capitals: u32,
    inside: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Own {
    pub word: String,
    typed: u32,
    said: u32,
}

fn fold(words: &[Word]) -> Vec<String> {
    words.iter().map(|w| w.text.to_lowercase()).collect()
}

pub fn learn<S: AsRef<str>>(
    typed: impl IntoIterator<Item = S>,
    said: impl IntoIterator<Item = S>,
) -> Vec<Own> {
    let mut seen: HashMap<String, Seen> = HashMap::new();
    for text in typed {
        let text = text.as_ref();
        let words = words(if text.len() > LONGEST_TYPED { "" } else { text });
        let folded = fold(&words);
        if !mostly_english(&words, &folded) {
            continue;
        }
        for word in folded.into_iter().collect::<HashSet<_>>() {
            if (SHORTEST..=LONGEST).contains(&word.chars().count()) {
                seen.entry(word).or_default().typed += 1;
            }
        }
    }
    for text in said {
        let words = words(text.as_ref());
        let folded = fold(&words);
        if !mostly_english(&words, &folded) {
            continue;
        }
        let mut here = HashSet::new();
        for (word, folded) in words.iter().zip(&folded) {
            let Some(seen) = seen.get_mut(folded) else {
                continue;
            };
            seen.said += u32::from(here.insert(folded));
            if !word.first {
                seen.inside += 1;
                seen.capitals += u32::from(word.text.contains(char::is_uppercase));
                *seen.forms.entry(word.text.to_string()).or_default() += 1;
            }
        }
    }
    let mut own: Vec<Own> = seen
        .into_iter()
        .filter(|(_, s)| s.said >= LEAST_SAID)
        .filter(|(word, s)| {
            !english::knows(word) || s.inside >= LEAST_CAPITALS && s.capitals * 5 >= s.inside * 4
        })
        .map(|(word, s)| Own {
            typed: s.typed,
            said: s.said,
            word: s
                .forms
                .into_iter()
                .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
                .map_or(word, |(form, _)| form),
        })
        .filter(|o| !english::everyones_name(&o.word))
        .collect();
    own.sort_by(|a, b| (b.typed, b.said, &a.word).cmp(&(a.typed, a.said, &b.word)));
    own.truncate(2 * MOST);
    let misheard = |one: &Own| {
        own.iter().any(|o| {
            o.said >= one.said.saturating_mul(MISHEARD) && near(&one.word, &o.word).is_some()
        })
    };
    let kept: Vec<bool> = own.iter().map(|one| !misheard(one)).collect();
    let mut kept = kept.into_iter();
    own.retain(|_| kept.next().unwrap_or_default());
    own.truncate(MOST);
    own
}

fn capital(word: &str) -> String {
    let mut letters = word.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    first.chain(letters).collect()
}

fn near(heard: &str, word: &str) -> Option<usize> {
    let (heard, word) = (heard.to_lowercase(), word.to_lowercase());
    let far = apart(&heard, &word);
    let most = match word.chars().count() {
        ..=4 => 1,
        5..=8 => 2,
        _ => 3,
    };
    let close = (1..=most).contains(&far);
    (close && Sound::of(&heard)?.like(&Sound::of(&word)?)).then_some(far)
}

#[derive(Debug, Default)]
pub struct Ear {
    words: Vec<String>,
    told: Vec<String>,
    known: HashSet<String>,
    left: HashSet<(String, String)>,
}

pub type Fixed = (String, String);

impl Ear {
    pub fn new(own: Vec<Own>, names: Vec<String>, left: HashSet<Fixed>) -> Ear {
        let spoken =
            |n: &String| n.chars().count() >= SHORTEST && n.chars().all(char::is_alphabetic);
        let own = own.into_iter().map(|o| (o.word, false));
        let names = names.into_iter().filter(spoken).map(|n| (n, true));
        let (mut words, mut told, mut known) = (vec![], vec![], HashSet::new());
        for (word, project) in own.chain(names) {
            if !known.insert(word.to_lowercase()) {
                continue;
            }
            let small = word.contains(char::is_lowercase);
            let told_as = capital(&word);
            let ordinary = project && GENERIC.contains(&word.as_str());
            if small && !ordinary && (project || word.contains(char::is_uppercase)) {
                told.push(told_as);
            }
            words.push(word);
        }
        told.truncate(MOST_TOLD);
        Ear {
            words,
            told,
            known,
            left,
        }
    }

    pub fn told(&self) -> &[String] {
        &self.told
    }

    pub fn recited(&self, text: &str) -> bool {
        let told: HashMap<String, usize> = self
            .told
            .iter()
            .enumerate()
            .map(|(i, w)| (w.to_lowercase(), i))
            .collect();
        let places = fold(&words(text));
        let places: Vec<Option<&usize>> = places.iter().map(|w| told.get(w)).collect();
        places.windows(RECITED).any(|w| {
            let next =
                |pair: &[Option<&usize>]| matches!(pair, [Some(a), Some(b)] if **b == **a + 1);
            w.windows(2).all(next)
        })
    }

    fn meant(&self, heard: &str) -> Option<&str> {
        let folded = heard.to_lowercase();
        if heard.chars().count() < SHORTEST_BY_SOUND
            || english::knows(&folded)
            || self.known.contains(&folded)
            || folded
                .strip_suffix('s')
                .is_some_and(|one| self.known.contains(one))
        {
            return None;
        }
        let mut best: Option<(usize, &str)> = None;
        let mut tied = false;
        for word in &self.words {
            if word.chars().count() < SHORTEST_BY_SOUND {
                continue;
            }
            let Some(far) = near(heard, word) else {
                continue;
            };
            match best {
                Some((least, _)) if far > least => {}
                Some((least, _)) if far == least => tied = true,
                Some(_) | None => (best, tied) = (Some((far, word.as_str())), false),
            }
        }
        let (_, word) = best.filter(|_| !tied)?;
        let left = self.left.contains(&(folded, word.to_lowercase()));
        (!left).then_some(word)
    }

    pub fn fix(&self, text: &str) -> (String, Vec<Fixed>) {
        let spoken = words(text);
        let folded = fold(&spoken);
        let mut fixed = vec![];
        if self.words.is_empty() || spoken.len() > 3 && !mostly_english(&spoken, &folded) {
            return (text.to_string(), fixed);
        }
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        for word in spoken {
            let at = word.text.as_ptr() as usize - rest.as_ptr() as usize;
            out.push_str(&rest[..at]);
            rest = &rest[at + word.text.len()..];
            let Some(meant) = self.meant(word.text) else {
                out.push_str(word.text);
                continue;
            };
            fixed.push((word.text.to_lowercase(), meant.to_lowercase()));
            if word.first && word.text.starts_with(char::is_uppercase) {
                out.push_str(&capital(meant));
            } else {
                out.push_str(meant);
            }
        }
        out.push_str(rest);
        (out, fixed)
    }
}

pub fn put_back(text: &str, fixed: &[Fixed]) -> Vec<Fixed> {
    let there: HashSet<String> = fold(&words(text)).into_iter().collect();
    let back = fixed.iter().filter(|(heard, _)| there.contains(heard));
    back.cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ear() -> Ear {
        let typed = [
            "open the corra repo and dication the text",
            "move arza to sail",
            "straigjt to the model",
            "is Corra faster on Sail?",
        ];
        let said = [
            "The Corra thread runs on Sail now, and `Coral` is only code.",
            "I moved Arza to Sail. Cora was a mishearing of Corra.",
            "In Corra, the model is ready. Your Arza thread sleeps on Sail.",
            "Now Arza runs on Sail with Corra beside it, and the model answers.",
            "Both Corra and Arza wake on Sail when the model is asked.",
        ];
        let own = learn(typed, said);
        let words: Vec<&str> = own.iter().map(|o| o.word.as_str()).collect();
        assert_eq!(words, ["Corra", "Sail", "Arza"]);
        let names = ["atelier", "corra", "my project", "app", "search"];
        let names = names.map(String::from).to_vec();
        Ear::new(own, names, HashSet::new())
    }

    #[test]
    fn names_people_use_are_learned_and_typos_and_ordinary_words_are_not() {
        assert_eq!(ear().told(), ["Corra", "Sail", "Arza", "Atelier"]);
    }

    #[test]
    fn a_misheard_name_is_written_as_meant_and_the_rest_stays() {
        let ear = ear();
        for (heard, meant) in [
            ("Kora's sidebar, please.", "Corra's sidebar, please."),
            ("Is Cora or Arsa faster?", "Is Corra or Arza faster?"),
            ("Put it in the Atalier repo.", "Put it in the atelier repo."),
        ] {
            assert_eq!(ear.fix(heard).0, meant);
        }
        for said in [
            "The core of the coral reef, sale or no sale.",
            "Corra and Sail are fine.",
            "Kara asked Quora about the razor.",
            "Ouvre le projet cora et montre la barre latérale.",
            "  Two  spaces,\nand a line. ",
            "",
        ] {
            assert_eq!(ear.fix(said), (said.to_string(), vec![]));
        }
    }

    #[test]
    fn a_word_changed_back_is_left_alone_from_then_on() {
        let (text, fixed) = ear().fix("Ask Cora about it.");
        assert_eq!(text, "Ask Corra about it.");
        assert_eq!(put_back("Ask Corra about it.", &fixed), vec![]);
        let back = put_back("Ask Cora about it, please.", &fixed);
        assert_eq!(back, fixed);
        let taught = Ear {
            left: back.into_iter().collect(),
            ..ear()
        };
        assert_eq!(taught.fix("Ask Cora or Kora.").0, "Ask Cora or Corra.");
    }

    #[test]
    fn reciting_the_list_is_told_from_naming_a_few() {
        let ear = ear();
        assert!(ear.recited("Put it in the Corra Sail Arza Atelier?"));
        assert!(!ear.recited("Move Corra and Arza to Sail, then Atelier."));
        assert!(!ear.recited("Corra, Sail."));
    }

    #[test]
    fn names_that_sound_alike_are_never_guessed_between() {
        let names = vec!["Corra".into(), "Korro".into()];
        let ear = Ear::new(vec![], names, HashSet::new());
        assert_eq!(ear.fix("Open Kerra now.").0, "Open Kerra now.");
    }
}
