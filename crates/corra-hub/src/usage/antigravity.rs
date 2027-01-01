use corra_proto::AgentKind;
use futures_util::future::BoxFuture;

use super::{Why, machines};
use crate::hub::HubRef;

pub fn check(hub: &HubRef, why: Why) -> BoxFuture<'_, ()> {
    machines::check(hub, why, AgentKind::Antigravity, "gemini.api_key")
}
