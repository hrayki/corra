use std::cmp::Ordering;

fn numbers(v: &str) -> Option<Vec<u64>> {
    v.split(['-', '+'])
        .next()?
        .split('.')
        .map(|p| p.parse().ok())
        .collect()
}

pub fn newer(latest: &str, installed: &str) -> bool {
    match (numbers(latest), numbers(installed)) {
        (Some(l), Some(i)) => l > i,
        (Some(_), None) => true,
        _ => false,
    }
}

pub fn newest_first(a: &str, b: &str) -> Ordering {
    numbers(b).cmp(&numbers(a)).then_with(|| b.cmp(a))
}
