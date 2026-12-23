use std::ops::Range;

use corra_proto::app::ContextPart;

use super::ask::{Asked, Grade, Worth};
use super::words::each_word;

const SPAN: usize = 24;
const USUAL_WORDS: f32 = 120.0;
const LEAD: usize = 5;
const MARKED: f32 = 0.3;
const MOST_MATCHES: usize = 10_000;

struct Match {
    asked: usize,
    grade: Grade,
    word: usize,
    at: Range<usize>,
}

pub struct Judged {
    pub score: f32,
    best: Range<usize>,
    marks: Vec<Range<usize>>,
}

fn matches(text: &str, asked: &[Asked]) -> (Vec<Match>, usize) {
    let mut found: Vec<Match> = vec![];
    let mut count = 0;
    each_word(text, |word, at, part| {
        for (i, a) in asked.iter().enumerate() {
            let Some(grade) = a.grade(word) else {
                continue;
            };
            let in_this_name = found.iter().rev().take_while(|m| m.word == count);
            if found.len() == MOST_MATCHES
                || in_this_name
                    .filter(|m| m.asked == i)
                    .any(|m| m.grade >= grade)
            {
                continue;
            }
            found.push(Match {
                asked: i,
                grade,
                word: count,
                at: at.clone(),
            });
        }
        if !part {
            count += 1;
        }
    });
    (found, count)
}

struct Window<'a> {
    value: f32,
    first: &'a Match,
    last: &'a Match,
}

fn best_window<'a>(found: &'a [Match], worth: &[Worth]) -> Option<Window<'a>> {
    let mut best: Option<Window> = None;
    let mut have = vec![0.0_f32; worth.len()];
    for (from, first) in found.iter().enumerate() {
        have.fill(0.0);
        let mut value = 0.0;
        for last in found.iter().skip(from) {
            let span = last.word.saturating_sub(first.word);
            if span > SPAN {
                break;
            }
            let (Some(had), Some(worth)) = (have.get_mut(last.asked), worth.get(last.asked)) else {
                continue;
            };
            let more = worth.of(last.grade);
            if more <= *had {
                continue;
            }
            value += more - *had;
            *had = more;
            let packed = value * (1.0 - 0.5 * span as f32 / (SPAN + 1) as f32);
            if best.as_ref().is_none_or(|b| packed > b.value) {
                best = Some(Window {
                    value: packed,
                    first,
                    last,
                });
            }
        }
    }
    best
}

pub fn covers(text: &str, asked: &[Asked]) -> Vec<Option<Grade>> {
    let (found, _) = matches(text, asked);
    (0..asked.len())
        .map(|i| {
            let of = found.iter().filter(|m| m.asked == i);
            of.map(|m| m.grade).max()
        })
        .collect()
}

pub fn judge(text: &str, asked: &[Asked], worth: &[Worth]) -> Option<Judged> {
    let (found, count) = matches(text, asked);
    let window = best_window(&found, worth)?;
    let long = 0.4 + 0.6 * count as f32 / USUAL_WORDS;
    let mut said = 0.0;
    let mut values = Vec::with_capacity(worth.len());
    for (i, worth) in worth.iter().enumerate() {
        let of = || found.iter().filter(|m| m.asked == i).map(|m| m.grade);
        let value = of().map(|g| worth.of(g)).fold(0.0, f32::max);
        let times: f32 = of().map(Grade::weight).sum();
        said += value * (0.8 + 0.2 * times / (times + long));
        values.push(value);
    }
    let most: f32 = worth.iter().map(Worth::most).sum();
    let close = if most > 0.0 { window.value / most } else { 0.0 };
    let telling = MARKED * values.iter().copied().fold(0.0, f32::max);
    let tells = |m: &&Match| values.get(m.asked).is_some_and(|v| *v >= telling);
    let mut marks: Vec<Range<usize>> = vec![];
    for m in found.iter().filter(tells) {
        match marks.last_mut() {
            Some(l) if m.at.start < l.end => l.end = l.end.max(m.at.end),
            _ => marks.push(m.at.clone()),
        }
    }
    Some(Judged {
        score: said * (0.8 + 0.4 * close),
        best: window.first.at.start..window.last.at.end,
        marks,
    })
}

fn cut(text: &str, best: &Range<usize>, room: usize) -> Range<usize> {
    let ahead = text.get(..best.start).unwrap_or_default();
    let line = ahead.rfind('\n').map_or(0, |i| i + 1);
    let near = text.floor_char_boundary(best.start.saturating_sub(room / LEAD));
    let start = if line >= near {
        line
    } else {
        let lead = ahead.get(near..).unwrap_or_default();
        lead.char_indices()
            .find(|(_, c)| c.is_whitespace())
            .map_or(best.start, |(i, c)| near + i + c.len_utf8())
    };
    let end = text.floor_char_boundary(start + room);
    if end == text.len() {
        return start..end;
    }
    let shown = text.get(start..end).unwrap_or_default();
    match shown.rfind(char::is_whitespace) {
        Some(i) if i > room / 2 => start..start + i,
        _ => start..end,
    }
}

fn noise(before: Option<char>, c: char) -> bool {
    matches!(c, '`' | '*') || c == '#' && matches!(before, None | Some('\n' | '#'))
}

pub fn context(text: &str, judged: &Judged, room: usize) -> Vec<ContextPart> {
    let shown = cut(text, &judged.best, room);
    let mut parts: Vec<ContextPart> = vec![];
    let mut push = |c: char, marked: bool| match parts.last_mut() {
        Some(p) if p.marked == marked => p.text.push(c),
        _ => parts.push(ContextPart {
            text: c.to_string(),
            marked,
        }),
    };
    if shown.start > 0 {
        push('…', false);
    }
    let mut marks = judged
        .marks
        .iter()
        .filter(|m| m.end > shown.start)
        .peekable();
    let ahead = text.get(..shown.start).unwrap_or_default();
    let mut before = ahead.chars().next_back();
    let mut gap = true;
    let body = text.get(shown.clone()).unwrap_or_default();
    for (i, c) in body.char_indices() {
        let at = shown.start + i;
        while marks.next_if(|m| m.end <= at).is_some() {}
        if c.is_whitespace() {
            if !gap {
                push(' ', false);
            }
            gap = true;
        } else if !noise(before, c) {
            push(c, marks.peek().is_some_and(|m| m.start <= at));
            gap = false;
        }
        before = Some(c);
    }
    if shown.end < text.trim_end().len() {
        push('…', false);
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::ask::asked;

    const SPACES: [&str; 10] = [
        " ",
        "\n",
        "\t",
        "\u{85}",
        "\u{a0}",
        "\u{2003}",
        "\u{2028}",
        "\u{202f}",
        "\u{3000}",
        " \u{3000}\n",
    ];
    const FILLERS: [&str; 9] = [
        "word",
        "é",
        "e\u{301}\u{327}",
        "🙂",
        "👩\u{200d}👩\u{200d}👧",
        "漢字",
        "ไทยนี้",
        "بَحث",
        "`**#_",
    ];

    fn worth() -> Worth {
        let mut worth = Worth::default();
        worth.set(Grade::Same, 5.0);
        worth
    }

    fn shown(text: &str, query: &str, room: usize) -> Vec<ContextPart> {
        let asked = asked(query);
        let worth = vec![worth(); asked.len()];
        judge(text, &asked, &worth).map_or_else(Vec::new, |j| context(text, &j, room))
    }

    #[test]
    fn context_holds_the_match_whatever_surrounds_it() {
        for room in [220, 700] {
            for space in SPACES {
                for filler in FILLERS {
                    let unit = format!("{filler}{space}");
                    let around = unit.repeat(1 + room / unit.len());
                    for shift in 0..13 {
                        for needle in ["needle", "針金"] {
                            let near = "a".repeat(shift);
                            let text = format!("{around}{near}{space}{needle}{space}{around}");
                            let parts = shown(&text, needle, room);
                            let marked: String = parts
                                .iter()
                                .filter(|p| p.marked)
                                .map(|p| p.text.as_str())
                                .collect();
                            assert_eq!(
                                marked, needle,
                                "{shift} letters after {unit:?}, room {room}"
                            );
                            let bytes: usize = parts.iter().map(|p| p.text.len()).sum();
                            assert!(bytes <= room + 2 * '…'.len_utf8(), "{bytes} of {room}");
                        }
                    }
                }
            }
        }
    }
}
