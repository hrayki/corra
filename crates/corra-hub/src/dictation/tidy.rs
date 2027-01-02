const FILLERS: [&str; 14] = [
    "um", "umm", "uhm", "uh", "uhh", "erm", "hm", "hmm", "mm", "mhm", "euh", "äh", "ähm", "öh",
];
const STUTTERS: [&str; 34] = [
    "a", "an", "and", "are", "as", "at", "be", "but", "for", "he", "i", "i'm", "if", "in", "is",
    "it", "it's", "my", "of", "on", "or", "she", "so", "that", "the", "they", "this", "to", "we",
    "what", "when", "with", "you", "your",
];

const LEAST_LOOPED: usize = 12;
const LEAST_AT_THE_CUT: usize = 3;

fn bare(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

fn mark(word: &str) -> &str {
    let end = word.trim_end_matches(|c: char| !c.is_alphanumeric()).len();
    &word[end..]
}

fn upper_first(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

const ENDINGS: [&str; 24] = [
    "app", "com", "conf", "css", "csv", "dev", "env", "exe", "html", "ini", "jpg", "json", "lock",
    "log", "mjs", "net", "org", "pdf", "png", "sql", "svg", "toml", "txt", "yaml",
];

fn apart(word: &str) -> impl Iterator<Item = &str> {
    let stop = word.find(['.', '?', '!']).filter(|&at| {
        let (before, after) = (&word[..at], &word[at + 1..]);
        let next = after.trim_end_matches(|c: char| !c.is_alphanumeric());
        before
            .chars()
            .rev()
            .take(2)
            .filter(|c| c.is_lowercase())
            .count()
            == 2
            && next.starts_with(char::is_uppercase)
            && (next == "I" || next.starts_with("I'") || next.chars().count() > 2)
            && !ENDINGS.contains(&next.to_lowercase().as_str())
            && next.chars().skip(1).all(|c| c.is_lowercase() || c == '\'')
    });
    let (first, second) = stop.map_or((word, None), |at| (&word[..=at], Some(&word[at + 1..])));
    std::iter::once(first).chain(second)
}

pub fn tidy(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut raise = false;
    for word in text.split_whitespace().flat_map(apart) {
        let plain = bare(word);
        let starts = out.last().is_none_or(|w| ends_sentence(w));
        if FILLERS.contains(&plain.as_str()) {
            let ended = mark(word).chars().any(|c| ".?!".contains(c));
            if ended && let Some(last) = out.last_mut() {
                let kept = last.trim_end_matches(',').len();
                last.truncate(kept);
                if !ends_sentence(last) {
                    last.push('.');
                }
            }
            raise |= starts && word.starts_with(char::is_uppercase);
            continue;
        }
        if let Some(last) = out.last_mut()
            && STUTTERS.contains(&plain.as_str())
            && bare(last) == plain
            && !ends_sentence(last)
        {
            let first = last.trim_end_matches(',').to_string();
            *last = format!("{first}{}", mark(word));
            continue;
        }
        out.push(if raise && starts {
            upper_first(word)
        } else {
            word.to_string()
        });
        raise = false;
    }
    out.join(" ")
}

pub fn unspaced(c: char) -> bool {
    matches!(c, '\u{3000}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}')
}

fn units(text: &str) -> Vec<(&str, String)> {
    let mut units: Vec<(&str, String)> = text
        .split_inclusive(|c: char| c.is_whitespace() || unspaced(c))
        .map(|unit| (unit, bare(unit)))
        .collect();
    units.retain(|(unit, _)| !unit.trim().is_empty());
    units
}

pub fn unlooped(text: &str, cut: bool) -> Option<String> {
    let units = units(text);
    let mut out = String::new();
    let mut looped = false;
    let mut at = 0;
    while at < units.len() {
        let left = &units[at..];
        let found = (1..=left.len() / 2).find_map(|block| {
            let same = (block..left.len())
                .take_while(|i| left[*i].1 == left[i - block].1)
                .count();
            let last = cut && at + block + same + 1 >= units.len();
            let least = if last { LEAST_AT_THE_CUT } else { LEAST_LOOPED };
            ((same / block + 1) >= least).then_some((block, same, last))
        });
        let (kept, skipped) = match found {
            Some((block, _, true)) => (block, left.len()),
            Some((block, same, false)) => (block, block + same - same % block),
            None => (1, 1),
        };
        looped |= found.is_some();
        out.extend(left[..kept].iter().map(|(unit, _)| *unit));
        at += skipped;
    }
    (looped || cut).then(|| out.trim_end_matches([',', ' ']).to_string())
}

fn ends_sentence(word: &str) -> bool {
    word.ends_with(['.', '?', '!', '…', '。', '？', '！'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ums_and_stutters_go_and_the_sentence_stays_whole() {
        for (said, kept) in [
            (
                "Yeah, we used to gather with all the kids, um, in the area where I lived.",
                "Yeah, we used to gather with all the kids, in the area where I lived.",
            ),
            (
                "Um, when you were a kid, what did you play?",
                "When you were a kid, what did you play?",
            ),
            (
                "And, and I, I didn't go. Uh, that, that one was fine, uh.",
                "And I didn't go. That one was fine.",
            ),
            (
                "Do not run git reset. I mean, run git status first.",
                "Do not run git reset. I mean, run git status first.",
            ),
            (
                "No, no, it is very, very good.",
                "No, no, it is very, very good.",
            ),
            (
                "Something like that.Yeah, it was. Is it on?I'm sure.",
                "Something like that. Yeah, it was. Is it on? I'm sure.",
            ),
            (
                "Open Cargo.Toml, client.Rs and corra.build in the U.S.A.",
                "Open Cargo.Toml, client.Rs and corra.build in the U.S.A.",
            ),
            ("Am Ende.Äpfel sind da.", "Am Ende. Äpfel sind da."),
            ("Um.", ""),
            ("Open the uh-oh page.", "Open the uh-oh page."),
        ] {
            assert_eq!(tidy(said), kept);
        }
    }

    #[test]
    fn a_model_stuck_on_a_word_leaves_it_once_and_a_real_stutter_stays() {
        let no = |times| "no, ".repeat(times);
        let stuck = format!("It's $75. Yeah, {}$75 each.", no(108));
        assert_eq!(
            unlooped(&stuck, false).unwrap(),
            "It's $75. Yeah, no, $75 each."
        );
        for (stuck, kept) in [
            (format!("Yeah, {}n", no(200)), "Yeah, no"),
            (
                format!("Open it and {}six", "six of, six people. ".repeat(4)),
                "Open it and six of, six people.",
            ),
            (format!("好的{}", "谢谢。".repeat(30)), "好的谢谢。"),
            (
                "No, no, it ran out of room he".into(),
                "No, no, it ran out of room he",
            ),
        ] {
            assert_eq!(unlooped(&stuck, true).unwrap(), kept);
        }
        let stutter = format!("There will be {}ramps. No, no, no.", "the ".repeat(10));
        assert_eq!(unlooped(&stutter, false), None);
    }
}
