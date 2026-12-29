use serde_json::{Value, json};

const AROUND: usize = 3;
const MOST_COMPARED: usize = 4_000_000;

pub(super) fn changes(content: &Value) -> Option<Value> {
    let mut out: Vec<Value> = vec![];
    for d in content.as_array().into_iter().flatten() {
        let (Some(path), Some(new)) = (d["path"].as_str(), d["newText"].as_str()) else {
            continue;
        };
        if d["type"] != "diff" {
            continue;
        }
        let Some(old) = d["oldText"].as_str() else {
            out.push(json!({ "path": path, "kind": { "type": "add" }, "diff": new }));
            continue;
        };
        let patch = patch(old, new);
        if patch.is_empty() {
            continue;
        }
        let same = out
            .iter_mut()
            .find(|c| c["path"] == path && c["kind"]["type"] == "update");
        match same {
            Some(c) => {
                let both = format!("{}{patch}", c["diff"].as_str().unwrap_or_default());
                c["diff"] = json!(both);
            }
            None => {
                out.push(json!({ "path": path, "kind": { "type": "update" }, "diff": patch }));
            }
        }
    }
    (!out.is_empty()).then_some(Value::Array(out))
}

fn patch(old: &str, new: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let steps = steps(&a, &b);
    let changed: Vec<usize> = (0..steps.len()).filter(|i| steps[*i].0 != ' ').collect();
    let mut hunks: Vec<(usize, usize)> = vec![];
    for i in changed {
        let (from, to) = (i.saturating_sub(AROUND), (i + AROUND + 1).min(steps.len()));
        match hunks.last_mut() {
            Some(last) if from <= last.1 => last.1 = to,
            _ => hunks.push((from, to)),
        }
    }
    let count = |of: &[(char, &str)], not: char| of.iter().filter(|(s, _)| *s != not).count();
    let mut out = String::new();
    for (from, to) in hunks {
        let (before, hunk) = (&steps[..from], &steps[from..to]);
        out.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            count(before, '+') + 1,
            count(hunk, '+'),
            count(before, '-') + 1,
            count(hunk, '-'),
        ));
        for (sign, line) in hunk {
            out.push(*sign);
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn steps<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<(char, &'a str)> {
    let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a_left, b_left) = (&a[start..], &b[start..]);
    let end = a_left
        .iter()
        .rev()
        .zip(b_left.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (mid_a, mid_b) = (&a_left[..a_left.len() - end], &b_left[..b_left.len() - end]);
    let kept = |lines: &[&'a str]| lines.iter().map(|l| (' ', *l)).collect::<Vec<_>>();
    let mut out = kept(&a[..start]);
    out.extend(between(mid_a, mid_b));
    out.extend(kept(&a_left[a_left.len() - end..]));
    out
}

fn between<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<(char, &'a str)> {
    let (n, m) = (a.len(), b.len());
    let mut out = vec![];
    let (mut i, mut j) = (0, 0);
    if n * m <= MOST_COMPARED {
        let mut same = vec![0u32; (n + 1) * (m + 1)];
        let at = |i: usize, j: usize| i * (m + 1) + j;
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                same[at(i, j)] = if a[i] == b[j] {
                    same[at(i + 1, j + 1)] + 1
                } else {
                    same[at(i + 1, j)].max(same[at(i, j + 1)])
                };
            }
        }
        while i < n && j < m {
            if a[i] == b[j] {
                out.push((' ', a[i]));
                i += 1;
                j += 1;
            } else if same[at(i + 1, j)] >= same[at(i, j + 1)] {
                out.push(('-', a[i]));
                i += 1;
            } else {
                out.push(('+', b[j]));
                j += 1;
            }
        }
    }
    out.extend(a[i..].iter().map(|l| ('-', *l)));
    out.extend(b[j..].iter().map(|l| ('+', *l)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_far_edits_in_a_file_show_as_two_hunks_without_the_lines_between() {
        let old: String = (1..=20).map(|n| format!("{n}\n")).collect();
        let new = old.replacen("2\n", "two\n", 1).replace("19\n", "19\nand\n");
        let edit = json!([{ "type": "diff", "path": "/w/a", "oldText": old, "newText": new }]);
        assert_eq!(
            changes(&edit).unwrap()[0]["diff"],
            "@@ -1,5 +1,5 @@\n 1\n-2\n+two\n 3\n 4\n 5\n@@ -17,4 +17,5 @@\n 17\n 18\n 19\n+and\n 20\n"
        );
    }
}
