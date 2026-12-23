pub const NOTE: &str = "[corra] ";
pub const COMPACT: &str = "/compact";
pub const CONTINUE: &str = "Your usage limit has reset. Continue where you left off.";

pub fn compacts(text: &str) -> bool {
    let after = text.trim().strip_prefix(COMPACT);
    after.is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}

pub fn is_message(text: &str) -> bool {
    !(text.starts_with(NOTE) || compacts(text) || text == CONTINUE)
}
