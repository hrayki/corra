pub fn parse_rfc3339_ms(s: &str) -> Option<i64> {
    let at: jiff::Timestamp = s.trim().parse().ok()?;
    Some(at.as_millisecond())
}

pub fn rfc3339(seconds: i64) -> anyhow::Result<String> {
    Ok(jiff::Timestamp::from_second(seconds)?.to_string())
}
