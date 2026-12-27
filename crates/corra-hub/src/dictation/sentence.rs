const SURE_AFTER: usize = 3;

pub struct Mark {
    pub to: u64,
    text: String,
}

#[derive(Default)]
pub struct Sentence {
    marks: Vec<Mark>,
    goes_on: Option<String>,
}

pub struct Over {
    pub text: String,
    pub to: u64,
}

fn bare(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace().filter(|w| !bare(w).is_empty())
}

fn after_words(text: &str, start: &str) -> Option<usize> {
    let mut found = words(text);
    let mut at = 0;
    for word in words(start) {
        let same = found.next().filter(|f| bare(f) == bare(word))?;
        at = same.as_ptr() as usize - text.as_ptr() as usize + same.len();
    }
    Some(at)
}

pub fn ends(text: &str) -> bool {
    text.trim_end_matches(['"', '\'', ')', '”', '’'])
        .ends_with(['.', '?', '!', '…', '。', '？', '！'])
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

fn only_first_is_upper(word: &str) -> bool {
    let mut letters = word.trim_matches(|c: char| !c.is_alphanumeric()).chars();
    letters.next().is_some_and(char::is_uppercase)
        && letters.clone().next().is_some()
        && letters.all(char::is_lowercase)
}

impl Sentence {
    pub fn text(&self) -> &str {
        self.marks.last().map_or("", |m| &m.text)
    }

    pub fn clear(&mut self) {
        *self = Sentence::default();
    }

    pub fn heard(&mut self, to: u64, text: String) -> Option<Over> {
        let text = self.going_on(text);
        self.marks.push(Mark { to, text });
        let whole = self.text();
        let (at, cut) = (0..self.marks.len() - 1).rev().find_map(|i| {
            let cut = after_words(whole, &self.marks[i].text)?;
            let sure = words(&whole[cut..]).count() >= SURE_AFTER;
            (ends(&whole[..cut]) && sure).then_some((i, cut))
        })?;
        Some(self.cut(at, cut))
    }

    pub fn shorten(&mut self, fits: impl Fn(u64) -> bool) -> Option<Over> {
        let whole = self.text();
        let mut known = (0..self.marks.len().saturating_sub(1))
            .filter_map(|i| Some((i, after_words(whole, &self.marks[i].text)?)));
        let (at, cut) = known
            .clone()
            .find(|(i, _)| fits(self.marks[*i].to))
            .or_else(|| known.next_back())?;
        Some(self.cut(at, cut))
    }

    fn cut(&mut self, at: usize, cut: usize) -> Over {
        let whole = self.text();
        let over = Over {
            text: whole[..cut].to_string(),
            to: self.marks[at].to,
        };
        let rest = whole[cut..].trim_start();
        let first = rest.split_whitespace().next().unwrap_or_default();
        let going = !over.text.is_empty() && !ends(&over.text);
        self.goes_on = going.then(|| first.to_string());
        self.marks.drain(..=at);
        self.marks.retain_mut(|m| {
            let Some(cut) = after_words(&m.text, &over.text) else {
                return false;
            };
            m.text = m.text[cut..].trim_start().to_string();
            true
        });
        over
    }

    fn going_on(&self, text: String) -> String {
        let Some(expected) = &self.goes_on else {
            return text;
        };
        let first = text.split_whitespace().next().unwrap_or_default();
        let as_before = bare(first) == bare(expected);
        let lower = if as_before {
            expected.starts_with(char::is_lowercase)
        } else {
            only_first_is_upper(first)
        };
        if lower { lower_first(&text) } else { text }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn say(s: &mut Sentence, to: u64, text: &str) -> Option<String> {
        s.heard(to, text.into()).map(|o| o.text)
    }

    #[test]
    fn a_full_stop_stays_only_once_the_sentence_is_really_over() {
        let mut s = Sentence::default();
        assert_eq!(say(&mut s, 1, "I was earlier using."), None);
        assert_eq!(
            say(&mut s, 2, "I was earlier using the Hex desktop app."),
            None
        );
        let more = "I was earlier using the Hex desktop app. I think";
        assert_eq!(say(&mut s, 3, more), None);
        let more = "I was earlier using the Hex desktop app. I think it ran Parakeet.";
        assert_eq!(
            say(&mut s, 4, more).unwrap(),
            "I was earlier using the Hex desktop app."
        );
        assert_eq!(s.text(), "I think it ran Parakeet.");
    }

    #[test]
    fn a_long_sentence_is_cut_at_a_pause_and_goes_on_without_a_capital() {
        let mut s = Sentence::default();
        say(&mut s, 10, "So when the hub.");
        say(&mut s, 20, "So when the hub restarts in the middle.");
        say(
            &mut s,
            30,
            "So when the hub restarts in the middle of a turn.",
        );
        let over = s.shorten(|from| from >= 20).unwrap();
        assert_eq!(
            (over.text.as_str(), over.to),
            ("So when the hub restarts in the middle", 20)
        );
        assert_eq!(s.text(), "of a turn.");
        say(&mut s, 40, "Of a turn, the app waits.");
        assert_eq!(s.text(), "of a turn, the app waits.");
    }

    #[test]
    fn a_name_keeps_its_capital_when_the_sentence_goes_on_with_it() {
        let mut s = Sentence::default();
        say(&mut s, 10, "I sent it to.");
        say(&mut s, 20, "I sent it to London yesterday.");
        s.shorten(|_| true).unwrap();
        say(&mut s, 30, "London yesterday, and I waited.");
        assert_eq!(s.text(), "London yesterday, and I waited.");
    }

    #[test]
    fn words_heard_differently_the_second_time_settle_nothing() {
        let mut s = Sentence::default();
        say(&mut s, 1, "But I imagine Iceland.");
        assert_eq!(
            say(&mut s, 2, "But I imagine I'll stay. It was too expensive."),
            None
        );
        assert!(s.shorten(|_| true).is_none());
    }
}
