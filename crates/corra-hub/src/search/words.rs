use std::ops::Range;

use icu_normalizer::DecomposingNormalizerBorrowed;
use icu_normalizer::properties::CanonicalCombiningClassMapBorrowed;

const LONGEST: usize = 64;
const LONGEST_RUN: usize = 1024;
const MOST_DIGIT_EDGES: usize = 3;
const SHORTEST_BARE: usize = 3;
const TATWEEL: char = '\u{0640}';
const ARTICLES: [&str; 6] = ["وال", "بال", "كال", "فال", "لل", "ال"];

static MARKS: CanonicalCombiningClassMapBorrowed = CanonicalCombiningClassMapBorrowed::new();
static NFKD: DecomposingNormalizerBorrowed = DecomposingNormalizerBorrowed::new_nfkd();

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    pub at: Range<usize>,
    pub part: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Lower,
    Upper,
    Digit,
    Unspaced,
    Mark,
    Joint,
    Gap,
}

#[derive(Clone, Copy)]
struct Letter {
    at: usize,
    end: usize,
    char: char,
    shape: Shape,
}

pub fn unspaced(c: char) -> bool {
    matches!(c as u32,
        0x0E00..=0x0EFF | 0x1000..=0x109F | 0x1780..=0x17FF | 0x3040..=0x30FF | 0x31F0..=0x31FF
        | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x3FFFF)
}

fn shape(c: char) -> Shape {
    if c == '_' {
        Shape::Joint
    } else if unspaced(c) {
        Shape::Unspaced
    } else if !c.is_ascii() && MARKS.get_u8(c) != 0 || c == TATWEEL {
        Shape::Mark
    } else if c.is_uppercase() {
        Shape::Upper
    } else if c.is_numeric() {
        Shape::Digit
    } else if c.is_alphabetic() {
        Shape::Lower
    } else {
        Shape::Gap
    }
}

fn fold_into(out: &mut String, c: char) {
    if c.is_ascii() {
        return out.push(c.to_ascii_lowercase());
    }
    if unspaced(c) || matches!(c, '가'..='힣') {
        return out.push(c);
    }
    for part in NFKD.normalize_iter(c.to_lowercase()) {
        match part {
            'ß' => out.push_str("ss"),
            'æ' => out.push_str("ae"),
            'œ' => out.push_str("oe"),
            'ø' => out.push('o'),
            'đ' => out.push('d'),
            'ł' => out.push('l'),
            'ı' => out.push('i'),
            'ς' => out.push('σ'),
            'ى' => out.push('ي'),
            'ة' => out.push('ه'),
            _ if part != TATWEEL && MARKS.get_u8(part) == 0 && part.is_alphanumeric() => {
                out.push(part);
            }
            _ => {}
        }
    }
}

fn folded(letters: &[Letter]) -> String {
    let mut out = String::with_capacity(letters.len());
    for l in letters.iter().filter(|l| l.shape != Shape::Joint) {
        fold_into(&mut out, l.char);
    }
    let bare = ARTICLES
        .iter()
        .find_map(|a| out.strip_prefix(a))
        .filter(|rest| rest.chars().count() >= SHORTEST_BARE);
    match bare {
        Some(rest) => rest.to_string(),
        None => out,
    }
}

fn changes(letters: &[Letter]) -> Vec<usize> {
    let digit = |l: &Letter| l.shape == Shape::Digit;
    let turns = |a: &Letter, b: &Letter| digit(a) != digit(b);
    let digit_edges = letters
        .iter()
        .zip(letters.iter().skip(1))
        .filter(|(a, b)| turns(a, b))
        .count();
    let after = letters.iter().skip(2).map(Some).chain([None]);
    letters
        .iter()
        .zip(letters.iter().skip(1))
        .zip(after)
        .enumerate()
        .filter(|(_, ((was, is), next))| match (was.shape, is.shape) {
            (Shape::Joint, _) => was.shape != is.shape,
            (_, Shape::Joint) => false,
            (Shape::Lower, Shape::Upper) => true,
            (Shape::Upper, Shape::Upper) => next.is_some_and(|n| n.shape == Shape::Lower),
            _ => turns(was, is) && digit_edges <= MOST_DIGIT_EDGES,
        })
        .map(|(i, _)| i + 1)
        .collect()
}

fn pairs(run: &[Letter], each: &mut impl FnMut(&str, Range<usize>, bool)) {
    if let [only] = run {
        return each(&only.char.to_string(), only.at..only.end, false);
    }
    for (a, b) in run.iter().zip(run.iter().skip(1)) {
        each(&String::from_iter([a.char, b.char]), a.at..b.end, false);
    }
}

fn spoken(run: &[Letter], each: &mut impl FnMut(&str, Range<usize>, bool)) {
    let Some(run) = unjoined(run) else {
        return;
    };
    let mut from = 0;
    for to in changes(run).into_iter().chain([run.len()]) {
        let part = run.get(from..to).filter(|part| part.len() < run.len());
        if let Some(part) = part.and_then(unjoined)
            && part.len() > 1
        {
            say(part, true, each);
        }
        from = to;
    }
    say(run, false, each);
}

fn unjoined(run: &[Letter]) -> Option<&[Letter]> {
    let real = |l: &Letter| l.shape != Shape::Joint;
    let (first, last) = (run.iter().position(real)?, run.iter().rposition(real)?);
    run.get(first..=last)
}

fn say(run: &[Letter], part: bool, each: &mut impl FnMut(&str, Range<usize>, bool)) {
    let (Some(first), Some(last)) = (run.first(), run.last()) else {
        return;
    };
    let mut said = folded(run);
    if said.len() > LONGEST {
        said.clear();
    }
    each(&said, first.at..last.end, part);
}

pub fn each_word(text: &str, mut each: impl FnMut(&str, Range<usize>, bool)) {
    let mut run: Vec<Letter> = vec![];
    let mut finish = |run: &mut Vec<Letter>| {
        match run.first().map(|l| l.shape) {
            Some(Shape::Unspaced) => pairs(run, &mut each),
            Some(_) => spoken(run, &mut each),
            None => {}
        }
        run.clear();
    };
    for (at, char) in text.char_indices() {
        let shape = shape(char);
        let end = at + char.len_utf8();
        if shape == Shape::Mark {
            if let Some(last) = run.last_mut() {
                last.end = end;
            }
            continue;
        }
        let breaks = run
            .first()
            .is_some_and(|f| (f.shape == Shape::Unspaced) != (shape == Shape::Unspaced));
        if breaks || shape == Shape::Gap || run.len() == LONGEST_RUN {
            finish(&mut run);
        }
        if shape != Shape::Gap {
            run.push(Letter {
                at,
                end,
                char,
                shape,
            });
        }
    }
    finish(&mut run);
}

pub fn words(text: &str) -> Vec<Word> {
    let mut out = vec![];
    each_word(text, |text, at, part| {
        out.push(Word {
            text: text.to_string(),
            at,
            part,
        });
    });
    out
}
