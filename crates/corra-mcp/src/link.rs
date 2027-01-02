use std::sync::Arc;
use std::time::Duration;

use rmcp::ClientLifecycleMode;
use rmcp::model::{
    CancelledNotification, CancelledNotificationParam, ClientCapabilities, ClientConfig,
    ClientNotification, ClientRequest, ElicitationCapability, FormElicitationCapability,
    Implementation, ProtocolVersion, RequestId, ServerPeerInfo, ServerResult, TASKS_EXTENSION_ID,
    UrlElicitationCapability,
};
use rmcp::service::{
    ClientInitializeError, Peer, PeerRequestOptions, RoleClient, RunningService, ServiceError,
    serve_client_with_lifecycle,
};
use rmcp::transport::streamable_http_client::StreamableHttpError;
use rmcp::transport::{DynamicTransportError, IntoTransport};
use serde::{Deserialize, Serialize};
use serde_json::{Map, json};
use tokio::sync::broadcast;
use url::Url;

use crate::apps::{APP_MIME_TYPE, APPS_EXTENSION_ID};
use crate::calls::{Call, Calls};
use crate::ear::Ear;
use crate::error::{Error, Result};
use crate::handler::Handler;
use crate::http::{Http, transport};
use crate::sse::OldSse;
use crate::watch::Change;

const CONNECT: Duration = Duration::from_secs(45);
const MOST_MISSED_CHANGES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Modern,
    Handshake(String),
    OldSse(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Offers {
    pub questions: bool,
    pub apps: bool,
}

pub(crate) struct Endpoint {
    pub(crate) http: Http,
    pub(crate) url: Url,
    pub(crate) largest: usize,
    pub(crate) app: Implementation,
    pub(crate) offers: Offers,
}

pub(crate) struct Link {
    pub(crate) protocol: Protocol,
    pub(crate) calls: Calls,
    pub(crate) changes: broadcast::Sender<Change>,
    pub(crate) tools_known: tokio::sync::OnceCell<()>,
    ear: Option<Arc<Ear>>,
    service: RunningService<RoleClient, Handler>,
}

struct Failed {
    error: Error,
    offered: Vec<ProtocolVersion>,
}

impl From<Error> for Failed {
    fn from(error: Error) -> Failed {
        Failed {
            error,
            offered: Vec::new(),
        }
    }
}

impl Endpoint {
    pub(crate) async fn connect(&self, known: Option<&Protocol>) -> Result<Link> {
        if let Some(known) = known {
            match self.attempt(known).await {
                Ok(link) => return Ok(link),
                Err(failed) if settles_it(&failed.error) => return Err(failed.error),
                Err(_) => {}
            }
        }
        let offered = match self.attempt(&Protocol::Modern).await {
            Ok(link) => return Ok(link),
            Err(failed) if settles_it(&failed.error) => return Err(failed.error),
            Err(failed) => failed.offered,
        };
        let handshake = Protocol::Handshake(newest_handshake(&offered));
        let error = match self.attempt(&handshake).await {
            Ok(link) => return Ok(link),
            Err(failed) if settles_it(&failed.error) => return Err(failed.error),
            Err(failed) => failed.error,
        };
        let oldest = ProtocolVersion::V_2024_11_05.as_str().to_string();
        match self.attempt(&Protocol::OldSse(oldest)).await {
            Ok(link) => Ok(link),
            Err(Failed {
                error: why @ (Error::SignInNeeded | Error::Blocked(_)),
                ..
            }) => Err(why),
            Err(_) => Err(error),
        }
    }

    async fn attempt(&self, protocol: &Protocol) -> Result<Link, Failed> {
        let (changes, _) = broadcast::channel(MOST_MISSED_CHANGES);
        let ear = Ear::new(changes.clone());
        let listening = Http {
            ear: Some(ear.clone()),
            ..self.http.clone()
        };
        let streamable = || transport(listening.clone(), self.url.as_str(), self.largest);
        let once = ClientLifecycleMode::Initialize;
        let connecting = async {
            match protocol {
                Protocol::Modern => {
                    let auto = ClientLifecycleMode::Auto {
                        preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                        legacy_version: Some(ProtocolVersion::LATEST_WITH_INITIALIZE),
                    };
                    self.serve(streamable(), auto, None, Some(ear), changes)
                        .await
                }
                Protocol::Handshake(version) => {
                    self.serve(streamable(), once, Some(version), Some(ear), changes)
                        .await
                }
                Protocol::OldSse(version) => {
                    let old = OldSse::open(self.http.clone(), &self.url, self.largest).await?;
                    self.serve(old, once, Some(version), None, changes).await
                }
            }
        };
        tokio::time::timeout(CONNECT, Box::pin(connecting))
            .await
            .map_err(|_| Error::TimedOut)?
    }

    async fn serve<T, E, A>(
        &self,
        transport: T,
        mode: ClientLifecycleMode,
        version: Option<&String>,
        ear: Option<Arc<Ear>>,
        changes: broadcast::Sender<Change>,
    ) -> Result<Link, Failed>
    where
        T: IntoTransport<RoleClient, E, A>,
        E: std::error::Error + Send + Sync + 'static,
    {
        let calls = Calls::default();
        let handler = Handler {
            config: self.config(version),
            calls: calls.clone(),
            changes: changes.clone(),
        };
        let service = serve_client_with_lifecycle(handler, transport, mode)
            .await
            .map_err(|error| {
                let failed = not_connected(error);
                Failed {
                    error: self.http.credentials.clean(failed.error),
                    ..failed
                }
            })?;
        let spoken = service
            .peer()
            .peer_info()
            .map(|info| info.protocol_version.clone())
            .unwrap_or_default();
        let named = spoken.as_str().to_string();
        Ok(Link {
            protocol: match (ear.is_none(), spoken.has_initialize()) {
                (true, _) => Protocol::OldSse(named),
                (false, true) => Protocol::Handshake(named),
                (false, false) => Protocol::Modern,
            },
            calls,
            changes,
            tools_known: tokio::sync::OnceCell::new(),
            ear,
            service,
        })
    }

    fn config(&self, version: Option<&String>) -> ClientConfig {
        let mut capabilities = ClientCapabilities::default();
        let mut extensions = std::collections::BTreeMap::new();
        extensions.insert(TASKS_EXTENSION_ID.to_string(), Map::new());
        if self.offers.apps {
            let mut settings = Map::new();
            settings.insert("mimeTypes".to_string(), json!([APP_MIME_TYPE]));
            extensions.insert(APPS_EXTENSION_ID.to_string(), settings);
        }
        capabilities.extensions = Some(extensions);
        if self.offers.questions {
            capabilities.elicitation = Some(
                ElicitationCapability::new()
                    .with_form(FormElicitationCapability::new())
                    .with_url(UrlElicitationCapability::new()),
            );
        }
        let mut config = ClientConfig::new(capabilities, self.app.clone());
        config.protocol_version = version
            .and_then(|v| serde_json::from_value(json!(v)).ok())
            .unwrap_or(ProtocolVersion::LATEST_WITH_INITIALIZE);
        config
    }
}

fn settles_it(error: &Error) -> bool {
    match error {
        Error::SignInNeeded
        | Error::MoreScopes(_)
        | Error::ClientNeeded { .. }
        | Error::NoSignIn
        | Error::SignIn(_)
        | Error::Forbidden
        | Error::Unreachable(_)
        | Error::TimedOut
        | Error::Blocked(_)
        | Error::Store(_)
        | Error::Settings(_) => true,
        Error::Busy { status, .. } => matches!(status, 429 | 503),
        Error::TooLarge | Error::Server { .. } | Error::Cancelled | Error::Protocol(_) => false,
    }
}

fn newest_handshake(offered: &[ProtocolVersion]) -> String {
    ProtocolVersion::KNOWN_VERSIONS
        .iter()
        .rev()
        .filter(|version| version.has_initialize())
        .find(|version| offered.contains(version))
        .unwrap_or(&ProtocolVersion::LATEST_WITH_INITIALIZE)
        .as_str()
        .to_string()
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the library may add kinds of this at any time"
)]
fn not_connected(error: ClientInitializeError) -> Failed {
    match error {
        ClientInitializeError::NoCompatibleProtocolVersion {
            server_supported, ..
        } => {
            let named: Vec<&str> = server_supported.iter().map(|v| v.as_str()).collect();
            Failed {
                error: Error::Protocol(format!("it only speaks {}", named.join(", "))),
                offered: server_supported,
            }
        }
        ClientInitializeError::LegacyFallbackFailed { fallback, .. } => not_connected(*fallback),
        ClientInitializeError::TransportError { error, .. } => on_the_way(&error).into(),
        ClientInitializeError::JsonRpcError(error) => Error::from_server(error).into(),
        ClientInitializeError::ConnectionClosed(_) => {
            Error::Protocol("it closed the connection".to_string()).into()
        }
        ClientInitializeError::ResponseTooLarge { .. } => Error::TooLarge.into(),
        _ => Error::Protocol("its first answer is unreadable".to_string()).into(),
    }
}

fn on_the_way(error: &DynamicTransportError) -> Error {
    let error = error.error.as_ref();
    if let Some(error) = error.downcast_ref::<Error>() {
        return error.clone();
    }
    match error.downcast_ref::<StreamableHttpError<Error>>() {
        Some(StreamableHttpError::Client(error)) => error.clone(),
        Some(StreamableHttpError::SessionExpired) => {
            Error::Protocol("it keeps ending the session".to_string())
        }
        Some(StreamableHttpError::ReinitializationFailed(error)) => {
            Error::from_server(error.clone())
        }
        Some(StreamableHttpError::SessionRecoveryTimeout) => Error::TimedOut,
        _ => Error::Unreachable("the connection broke off".to_string()),
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the library may add kinds of this at any time"
)]
pub(crate) fn failed(error: ServiceError) -> Error {
    match error {
        ServiceError::McpError(error) => Error::from_server(error),
        ServiceError::TransportSend(error) => on_the_way(&error),
        ServiceError::TransportClosed => Error::Unreachable("the connection closed".to_string()),
        ServiceError::Timeout { .. } => Error::TimedOut,
        ServiceError::ResponseTooLarge { .. } => Error::TooLarge,
        ServiceError::ListPaginationExceeded { .. } => Error::TooLarge,
        ServiceError::ResponseDecode { method, path, .. } => {
            Error::Protocol(format!("{method} came back with an unreadable {path}"))
        }
        _ => Error::Protocol("it isn't an answer to what was asked".to_string()),
    }
}

impl Link {
    pub(crate) fn peer(&self) -> &Peer<RoleClient> {
        self.service.peer()
    }

    pub(crate) fn info(&self) -> Arc<ServerPeerInfo> {
        self.peer().peer_info().unwrap_or_else(|| {
            Arc::new(ServerPeerInfo::new(
                ProtocolVersion::default(),
                Default::default(),
            ))
        })
    }

    pub(crate) fn alive(&self) -> bool {
        !self.service.is_closed() && !self.peer().is_transport_closed()
    }

    pub(crate) fn hears(&self) -> bool {
        let has_stream = self.ear.as_ref().is_none_or(|ear| ear.is_open());
        self.alive() && (self.modern() || has_stream)
    }

    pub(crate) fn hang_up(&self) {
        self.service.cancellation_token().cancel();
    }

    pub(crate) fn modern(&self) -> bool {
        self.protocol == Protocol::Modern
    }

    pub(crate) async fn send(
        &self,
        request: ClientRequest,
        call: &Arc<Call>,
    ) -> Result<ServerResult> {
        let handle = {
            let mut entry = self.calls.entry().await;
            let options = PeerRequestOptions::no_options();
            let handle = self
                .peer()
                .send_request_with_option(request, options)
                .await
                .map_err(failed)?;
            entry.add(
                handle.id.clone(),
                handle.progress_token.clone(),
                call.clone(),
            );
            handle
        };
        let mut unanswered = Unanswered {
            peer: self.peer().clone(),
            calls: self.calls.clone(),
            id: Some(handle.id.clone()),
        };
        let answer = handle.await_response().await;
        if let Some(id) = unanswered.id.take() {
            self.calls.done(&id).await;
        }
        answer.map_err(failed)
    }
}

struct Unanswered {
    peer: Peer<RoleClient>,
    calls: Calls,
    id: Option<RequestId>,
}

impl Drop for Unanswered {
    fn drop(&mut self) {
        let Some(id) = self.id.take() else {
            return;
        };
        let (peer, calls) = (self.peer.clone(), self.calls.clone());
        tokio::spawn(async move {
            calls.done(&id).await;
            let cancelled =
                CancelledNotification::new(CancelledNotificationParam::new(Some(id), None));
            let told = peer.send_notification(ClientNotification::CancelledNotification(cancelled));
            if told.await.is_err() {
                tracing::debug!("an MCP server wasn't told that a call was cancelled");
            }
        });
    }
}
