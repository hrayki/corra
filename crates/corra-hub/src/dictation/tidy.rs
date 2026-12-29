const FILLERS: [&str; 14] = [
    "um", "umm", "uhm", "uh", "uhh", "erm", "hm", "hmm", "mm", "mhm", "euh", "äh", "ähm", "öh",
];
const STUTTERS: [&str; 34] = [
    "a", "an", "and", "are", "as", "at", "be", "but", "for", "he", "i", "i'm", "if", "in", "is",
    "it", "it's", "my", "of", "on", "or", "she", "so", "that", "the", "they", "this", "to", "we",
    "what", "when", "with", "you", "your",
];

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
}
