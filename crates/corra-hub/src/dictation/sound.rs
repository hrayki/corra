fn vowel(c: Option<&char>) -> bool {
    c.is_some_and(|c| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y'))
}

fn one(word: &[char], hard: bool) -> String {
    let mut out = String::new();
    let mut at = 0;
    let mut before = None;
    while at < word.len() {
        let c = word[at];
        let rest = &word[at..];
        let starts = |s: &str| s.chars().enumerate().all(|(i, c)| rest.get(i) == Some(&c));
        let (code, long) = if starts("tion") || starts("sion") {
            ("X", 2)
        } else if starts("tch") {
            ("X", 3)
        } else if starts("ch") {
            (if hard { "K" } else { "X" }, 2)
        } else if starts("sh") {
            ("X", 2)
        } else if starts("ph") {
            ("F", 2)
        } else if starts("th") {
            ("0", 2)
        } else if starts("dge") {
            ("J", 2)
        } else if starts("ck") {
            ("K", 2)
        } else if starts("gh") && !vowel(rest.get(2)) || at == 0 && starts("kn") {
            ("", if c == 'g' { 2 } else { 1 })
        } else {
            let code = match c {
                'a' | 'e' | 'i' | 'o' | 'u' | 'y' | 'w' if at == 0 => "A",
                'b' | 'p' => "P",
                'c' if rest.get(1).is_some_and(|n| matches!(n, 'e' | 'i' | 'y')) => "S",
                'c' | 'k' | 'q' => "K",
                'g' if !hard && rest.get(1).is_some_and(|n| matches!(n, 'e' | 'i' | 'y')) => "J",
                'g' => "G",
                'd' | 't' => "T",
                'f' | 'v' => "F",
                'j' => "J",
                'l' => "L",
                'm' => "M",
                'n' => "N",
                'r' => "R",
                's' | 'z' => "S",
                'x' if at == 0 => "S",
                'x' => "KS",
                _ => "",
            };
            (code, 1)
        };
        if !code.is_empty() && before != Some(code) {
            out.push_str(code);
        }
        before = (!code.is_empty()).then_some(code);
        at += long;
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sound([String; 2]);

impl Sound {
    pub fn of(word: &str) -> Option<Sound> {
        let word: Vec<char> = word.chars().flat_map(char::to_lowercase).collect();
        let spoken = word.iter().all(char::is_ascii_alphabetic);
        let sound = Sound([one(&word, false), one(&word, true)]);
        (spoken && !sound.0[0].is_empty()).then_some(sound)
    }

    pub fn like(&self, other: &Sound) -> bool {
        self.0.iter().any(|s| other.0.contains(s))
    }
}

pub fn apart(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let changed = corner + usize::from(x != *y);
            corner = row[j + 1];
            row[j + 1] = changed.min(corner + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}
