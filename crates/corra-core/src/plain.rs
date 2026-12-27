pub fn start_of(markdown: &str, most: usize) -> String {
    let flat = markdown
        .lines()
        .map(|l| l.trim().trim_start_matches(['#', '>', '-', '*']).trim())
        .filter(|l| !l.is_empty() && !l.starts_with("```"))
        .collect::<Vec<_>>()
        .join(" ")
        .replace("**", "")
        .replace('`', "");
    if flat.chars().count() <= most {
        return flat;
    }
    let mut cut: String = flat.chars().take(most - 1).collect();
    cut.push('…');
    cut
}
