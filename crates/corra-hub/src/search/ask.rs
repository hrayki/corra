use std::iter;

use super::words::{Word, unspaced, words};

const MOST_WORDS: usize = 16;
const MOST_LETTERS: usize = 1000;
const SHORTEST_STEM: usize = 3;
pub const MOST_EDITS: usize = 2;
const ENDINGS: [&str; 3] = [
    "a able ada adas ado ados age al am ami amos an ando ant ar as ate ated ates ating ation ations aux cion ciones \
     cy e ed em en end ent ents er era ern ers es est et ez i iendo ible ic ication ications ie ied ier ies ieren \
     iert ification ing ings ion ions ir ity ive ization ize ized izing lich ly ment ments n ness o on or ors os ous \
     r re s sion sions st t te ten tion tions ung ungen ure ures x y z",
    "а ам ами ать ах ая е его еи ем ение ения ет и ие ии ил ила или ить ия ов ого ое ои ом ости ость у ут ую ы ые ыи \
     ых ь я ят",
    "ات ان ه ها ون ي ين يه",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Grade {
    Typo,
    Start,
    Form,
    Same,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Worth {
    same: f32,
    form: f32,
    start: f32,
    typo: f32,
}

impl Worth {
    pub fn of(&self, grade: Grade) -> f32 {
        match grade {
            Grade::Same => self.same,
            Grade::Form => self.form,
            Grade::Start => self.start,
            Grade::Typo => self.typo,
        }
    }

    pub fn set(&mut self, grade: Grade, worth: f32) {
        *match grade {
            Grade::Same => &mut self.same,
            Grade::Form => &mut self.form,
            Grade::Start => &mut self.start,
            Grade::Typo => &mut self.typo,
        } = worth;
    }

    pub fn most(&self) -> f32 {
        self.same.max(self.form).max(self.start).max(self.typo)
    }
}

impl Grade {
    pub fn weight(self) -> f32 {
        match self {
            Grade::Same => 1.0,
            Grade::Form => 0.85,
            Grade::Start => 0.7,
            Grade::Typo => 0.5,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    pub text: String,
    pub joined: Vec<String>,
    pub meant: Vec<String>,
    chars: Vec<char>,
    typing: bool,
}

impl Asked {
    fn new(text: String) -> Self {
        Asked {
            chars: text.chars().collect(),
            text,
            joined: vec![],
            meant: vec![],
            typing: false,
        }
    }

    fn unspaced(&self) -> bool {
        self.chars.iter().any(|c| unspaced(*c))
    }

    pub fn same(&self) -> Vec<String> {
        let mut same = self.joined.clone();
        same.push(self.text.clone());
        same
    }

    pub fn begins(&self) -> Option<String> {
        self.may_begin().then(|| format!("\"{}\" *", self.text))
    }

    fn may_begin(&self) -> bool {
        (self.chars.len() == 1) == self.unspaced()
    }

    pub fn grade(&self, word: &str) -> Option<Grade> {
        if word == self.text || self.joined.iter().any(|j| j == word) {
            Some(Grade::Same)
        } else if !self.unspaced() && same_stem(&self.chars, word) {
            Some(Grade::Form)
        } else if self.may_begin() && word.starts_with(&self.text) {
            Some(Grade::Start)
        } else {
            self.meant.iter().any(|m| m == word).then_some(Grade::Typo)
        }
    }

    pub fn typos(&self, word: &str) -> Option<usize> {
        let allowed = match self.chars.len() {
            0..=3 => return None,
            4..=7 => 1,
            _ => MOST_EDITS,
        };
        if self.unspaced() || self.chars.iter().any(|c| c.is_numeric()) {
            return None;
        }
        let typing = self.typing && self.chars.len() > 4;
        edits(&self.chars, word, allowed, typing).filter(|n| *n > 0)
    }

    pub fn stem_start(&self) -> Option<String> {
        let stem = self.chars.get(..SHORTEST_STEM)?;
        (!self.unspaced()).then(|| stem.iter().collect())
    }

    pub fn first_letters(&self) -> Vec<String> {
        self.chars.iter().take(2).map(char::to_string).collect()
    }
}

fn same_stem(asked: &[char], word: &str) -> bool {
    let shared = asked
        .iter()
        .zip(word.chars())
        .take_while(|(a, b)| **a == *b)
        .count();
    if shared < SHORTEST_STEM {
        return false;
    }
    let word: Vec<char> = word.chars().collect();
    if shared * 2 < asked.len().max(word.len()) {
        return false;
    }
    let (stem, _) = asked.split_at_checked(shared).unwrap_or_default();
    ends_as(stem, asked) && ends_as(stem, &word)
}

fn ends_as(stem: &[char], whole: &[char]) -> bool {
    let rest = whole.strip_prefix(stem).unwrap_or_default();
    is_ending(rest)
        || rest
            .split_first()
            .is_some_and(|(first, after)| stem.last() == Some(first) && is_ending(after))
}

fn is_ending(rest: &[char]) -> bool {
    let rest: String = rest.iter().collect();
    let mut endings = ENDINGS.iter().flat_map(|e| e.split_whitespace());
    rest.is_empty() || endings.any(|e| e == rest)
}

fn edits(asked: &[char], word: &str, allowed: usize, typing: bool) -> Option<usize> {
    let word: Vec<char> = word.chars().take(asked.len() + allowed + 1).collect();
    if word.len() + allowed < asked.len() || !typing && word.len() > asked.len() + allowed {
        return None;
    }
    let mut before: Vec<usize> = vec![];
    let mut last: Vec<usize> = (0..=word.len()).collect();
    let mut asked_before = None;
    for (i, a) in asked.iter().enumerate() {
        let mut left = i + 1;
        let mut row = vec![left];
        let mut word_before = None;
        let swapped = iter::once(None)
            .chain(before.iter().copied().map(Some))
            .chain(iter::repeat(None));
        for (((w, diagonal), above), swapped) in
            word.iter().zip(&last).zip(last.iter().skip(1)).zip(swapped)
        {
            let mut least = (diagonal + usize::from(a != w))
                .min(above + 1)
                .min(left + 1);
            if asked_before == Some(w)
                && word_before == Some(a)
                && let Some(swapped) = swapped
            {
                least = least.min(swapped + 1);
            }
            row.push(least);
            left = least;
            word_before = Some(w);
        }
        if row.iter().all(|n| *n > allowed) {
            return None;
        }
        before = std::mem::replace(&mut last, row);
        asked_before = Some(a);
    }
    let least = if typing {
        last.iter().min().copied()
    } else {
        last.last().copied()
    };
    least.filter(|n| *n <= allowed)
}

pub fn asked(query: &str) -> Vec<Asked> {
    let query: String = query.chars().take(MOST_LETTERS).collect();
    let found = words(&query);
    let last = found.len().saturating_sub(1);
    let mut names: Vec<(Asked, bool)> = vec![];
    let mut parts = 0;
    for (i, Word { text, part, .. }) in found.into_iter().enumerate() {
        if part {
            if !text.is_empty() {
                parts += 1;
                names.push((Asked::new(text), false));
            }
            continue;
        }
        if parts > 0 {
            for (a, _) in names.iter_mut().rev().take(parts) {
                a.joined
                    .extend(Some(text.clone()).filter(|t| !t.is_empty()));
            }
            parts = 0;
            continue;
        }
        let new = Asked::new(text);
        let just_begun = i == last && new.chars.len() == 1 && !new.unspaced();
        if !(new.text.is_empty() || just_begun && !names.is_empty()) {
            let spaced = !new.unspaced();
            names.push((new, spaced));
        }
    }
    let neighbours: Vec<Option<String>> = names
        .iter()
        .zip(names.iter().skip(1))
        .map(|((a, one), (b, two))| (*one && *two).then(|| format!("{}{}", a.text, b.text)))
        .collect();
    for (i, both) in neighbours.into_iter().enumerate() {
        for (a, _) in names.iter_mut().skip(i).take(2) {
            a.joined.extend(both.clone());
        }
    }
    let mut kept: Vec<Asked> = vec![];
    for (a, _) in names {
        match kept.iter_mut().find(|k| k.text == a.text) {
            Some(k) => k.joined.extend(a.joined),
            None => kept.push(a),
        }
    }
    kept.truncate(MOST_WORDS);
    if let Some(end) = kept.last_mut() {
        end.typing = !query.ends_with(char::is_whitespace);
    }
    kept
}
