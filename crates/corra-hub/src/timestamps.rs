pub fn parse_rfc3339_ms(s: &str) -> Option<i64> {
    let at: jiff::Timestamp = s.trim().parse().ok()?;
    Some(at.as_millisecond())
}
