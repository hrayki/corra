use anyhow::{Result, bail};
use corra_core::notes::{NOTE, compacts};
use corra_proto::*;

pub(super) fn parts(caller: &Thread, from: &Project, text: &str) -> Result<Vec<InputPart>> {
    if compacts(text) {
        return Ok(vec![InputPart::Text { text: text.into() }]);
    }
    let mut own = text.trim();
    while let Some(rest) = own.strip_prefix(NOTE.trim_end()) {
        own = rest.trim_start();
    }
    if own.is_empty() {
        bail!("the message is empty");
    }
    Ok(vec![
        InputPart::Sender {
            thread: caller.id,
            title: caller.title.clone(),
            project: from.name.clone(),
        },
        InputPart::Text { text: own.into() },
    ])
}
