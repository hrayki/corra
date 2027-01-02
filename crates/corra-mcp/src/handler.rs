#![expect(
    deprecated,
    reason = "older servers still ask for sampling and roots, which the library marks as deprecated"
)]

use rmcp::ClientHandler;
use rmcp::model::{
    ClientConfig, CreateMessageRequestParams, CreateMessageResult, CustomNotification,
    ElicitRequestParams, ElicitResult, ElicitationAction, ErrorCode, ErrorData, ListRootsResult,
    ProgressNotificationParam, ResourceUpdatedNotificationParam,
};
use rmcp::service::{InboundStreamOrigin, NotificationContext, RequestContext, RoleClient};
use tokio::sync::broadcast;

use crate::ask;
use crate::calls::{Asker, Calls};
use crate::watch::Change;

pub(crate) struct Handler {
    pub(crate) config: ClientConfig,
    pub(crate) calls: Calls,
    pub(crate) changes: broadcast::Sender<Change>,
}

impl Handler {
    fn tell(&self, change: Change) {
        if self.changes.send(change).is_err() {
            tracing::trace!("nobody waits for an MCP server's changes");
        }
    }
}

const WHOSE: &str = "this question doesn't say which call it belongs to, and calls of different people are running, so nobody was asked";
const OFFERED_BY_NOBODY: &str = "this client doesn't offer that";

fn not_offered() -> ErrorData {
    ErrorData::new(ErrorCode::METHOD_NOT_FOUND, OFFERED_BY_NOBODY, None)
}

impl ClientHandler for Handler {
    fn get_info(&self) -> ClientConfig {
        self.config.clone()
    }

    async fn create_message(
        &self,
        _params: CreateMessageRequestParams,
        _context: RequestContext<RoleClient>,
    ) -> Result<CreateMessageResult, ErrorData> {
        Err(not_offered())
    }

    async fn list_roots(
        &self,
        _context: RequestContext<RoleClient>,
    ) -> Result<ListRootsResult, ErrorData> {
        Err(not_offered())
    }

    async fn create_elicitation(
        &self,
        asked: ElicitRequestParams,
        context: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, ErrorData> {
        let during = match context.extensions.get::<InboundStreamOrigin>() {
            Some(InboundStreamOrigin::OutboundRequest(id)) => Some(id),
            Some(InboundStreamOrigin::Unassociated) | None => None,
        };
        let cancel = || ElicitResult::new(ElicitationAction::Cancel);
        let call = match self.calls.that_asked(during).await {
            Asker::Is(call) => call,
            Asker::Ended => return Ok(cancel()),
            Asker::Unclear(calls) => {
                for call in calls {
                    call.caller.question_refused();
                }
                let why = ErrorData::new(ErrorCode::INVALID_REQUEST, WHOSE, None);
                return Err(why);
            }
        };
        let _asking = call.asking();
        tokio::select! {
            answer = ask::put(call.caller.as_ref(), asked) => Ok(answer),
            () = call.over.cancelled() => Ok(cancel()),
            () = context.ct.cancelled() => Ok(cancel()),
        }
    }

    async fn on_progress(
        &self,
        said: ProgressNotificationParam,
        _context: NotificationContext<RoleClient>,
    ) {
        self.calls.progress(said).await;
    }

    async fn on_resource_updated(
        &self,
        said: ResourceUpdatedNotificationParam,
        _context: NotificationContext<RoleClient>,
    ) {
        self.tell(Change::Resource(said.uri));
    }

    async fn on_resource_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.tell(Change::Resources);
    }

    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.tell(Change::Tools);
    }

    async fn on_prompt_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.tell(Change::Prompts);
    }

    async fn on_custom_notification(
        &self,
        said: CustomNotification,
        _context: NotificationContext<RoleClient>,
    ) {
        if said.method != "notifications/elicitation/complete" {
            return;
        }
        let id = said
            .params
            .as_ref()
            .and_then(|p| p["elicitationId"].as_str());
        if let Some(id) = id {
            self.calls.link_finished(id).await;
        }
    }
}
