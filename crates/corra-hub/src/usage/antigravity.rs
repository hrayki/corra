use corra_proto::AgentKind;
use futures_util::future::BoxFuture;

use super::machines;
use crate::hub::HubRef;

pub fn check(hub: &HubRef, during_turns: bool) -> BoxFuture<'_, ()> {
    machines::check(hub, during_turns, AgentKind::Antigravity, "gemini.api_key")
}
