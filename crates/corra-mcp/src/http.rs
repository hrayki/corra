use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::BoxStream;
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::{ClientJsonRpcMessage, ServerJsonRpcMessage};
use rmcp::transport::streamable_http_client::{
    StreamableHttpClient, StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
    StreamableHttpError, StreamableHttpPostResponse, StreamableHttpResponseLimits,
};
use sse_stream::{Error as SseError, Sse};

use crate::ear::Ear;
use crate::error::{Error, shorten};
use crate::net::unreachable;
use crate::signin::{Credentials, Keys};

const LONGEST_REASON: usize = 300;

type Trouble = StreamableHttpError<Error>;
type Headers = HashMap<HeaderName, HeaderValue>;
pub(crate) type Events = BoxStream<'static, Result<Sse, SseError>>;

#[derive(Clone)]
pub(crate) struct Http {
    pub(crate) client: reqwest::Client,
    pub(crate) credentials: Arc<Credentials>,
    pub(crate) ear: Option<Arc<Ear>>,
}

pub(crate) fn transport(
    http: Http,
    url: &str,
    largest: usize,
) -> StreamableHttpClientTransport<Http> {
    let config = StreamableHttpClientTransportConfig::with_uri(url)
        .max_sse_event_size(largest)
        .max_json_response_size(largest)
        .max_error_response_size(4 << 10);
    StreamableHttpClientTransport::with_client(http, config)
}

impl Http {
    async fn with_keys<T, F>(
        &self,
        headers: Headers,
        send: impl Fn(reqwest::Client, Headers) -> F,
    ) -> Result<T, Trouble>
    where
        F: Future<Output = Result<T, StreamableHttpError<reqwest::Error>>>,
    {
        let mut again = false;
        loop {
            let Keys {
                headers: keys,
                token,
            } = self
                .credentials
                .keys()
                .await
                .map_err(StreamableHttpError::Client)?;
            let mut headers = headers.clone();
            headers.extend(keys);
            let error = match send(self.client.clone(), headers).await {
                Ok(answer) => return Ok(answer),
                Err(error) => error,
            };
            match turned_away(&error) {
                Some(TurnedAway::Unknown(header)) => {
                    let token = token.filter(|_| !again);
                    let renewed = self.credentials.refused(header.as_deref(), token).await;
                    renewed.map_err(StreamableHttpError::Client)?;
                    again = true;
                }
                Some(TurnedAway::Forbidden(header)) => {
                    let why = self.credentials.forbidden(header.as_deref()).await;
                    return Err(StreamableHttpError::Client(why));
                }
                None => return Err(self.explained(error)),
            }
        }
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the library may add kinds of this at any time"
    )]
    fn explained(&self, error: StreamableHttpError<reqwest::Error>) -> Trouble {
        match error {
            StreamableHttpError::SessionExpired => StreamableHttpError::SessionExpired,
            StreamableHttpError::ServerDoesNotSupportSse => {
                StreamableHttpError::ServerDoesNotSupportSse
            }
            StreamableHttpError::Client(error) => StreamableHttpError::Client(unreachable(&error)),
            StreamableHttpError::ResponseBodyTooLarge { .. } => {
                StreamableHttpError::Client(Error::TooLarge)
            }
            StreamableHttpError::HttpStatus(status) => StreamableHttpError::Client(Error::Busy {
                status: status.status,
                retry_after: status
                    .retry_after
                    .and_then(|after| after.trim().parse().ok())
                    .map(Duration::from_secs),
            }),
            error => {
                let text = self.credentials.scrub(&error.to_string());
                StreamableHttpError::Client(Error::Protocol(shorten(&text, LONGEST_REASON)))
            }
        }
    }
}

enum TurnedAway {
    Unknown(Option<String>),
    Forbidden(Option<String>),
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the library may add kinds of this at any time"
)]
fn turned_away(error: &StreamableHttpError<reqwest::Error>) -> Option<TurnedAway> {
    match error {
        StreamableHttpError::AuthRequired(asked) => Some(TurnedAway::Unknown(Some(
            asked.www_authenticate_header.clone(),
        ))),
        StreamableHttpError::InsufficientScope(asked) => Some(TurnedAway::Forbidden(Some(
            asked.www_authenticate_header.clone(),
        ))),
        StreamableHttpError::UnexpectedServerResponse(text) if text.starts_with("HTTP 401") => {
            Some(TurnedAway::Unknown(None))
        }
        StreamableHttpError::UnexpectedServerResponse(text) if text.starts_with("HTTP 403") => {
            Some(TurnedAway::Forbidden(None))
        }
        StreamableHttpError::Client(error) => match error.status()?.as_u16() {
            401 => Some(TurnedAway::Unknown(None)),
            403 => Some(TurnedAway::Forbidden(None)),
            _ => None,
        },
        _ => None,
    }
}

impl StreamableHttpClient for Http {
    type Error = Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        auth: Option<String>,
        headers: Headers,
    ) -> Result<StreamableHttpPostResponse, Trouble> {
        let limits = StreamableHttpResponseLimits::default();
        self.post_message_with_response_limits(uri, message, session, auth, headers, limits)
            .await
    }

    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        _auth: Option<String>,
        headers: Headers,
        limits: StreamableHttpResponseLimits,
    ) -> Result<StreamableHttpPostResponse, Trouble> {
        self.with_keys(headers, |client, headers| {
            let (uri, message, session) = (uri.clone(), message.clone(), session.clone());
            async move {
                client
                    .post_message_with_response_limits(uri, message, session, None, headers, limits)
                    .await
            }
        })
        .await
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        _auth: Option<String>,
        headers: Headers,
    ) -> Result<(), Trouble> {
        self.with_keys(headers, |client, headers| {
            let (uri, session) = (uri.clone(), session.clone());
            async move { client.delete_session(uri, session, None, headers).await }
        })
        .await
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last_event: Option<String>,
        auth: Option<String>,
        headers: Headers,
    ) -> Result<Events, Trouble> {
        let largest = StreamableHttpResponseLimits::default().max_sse_event_size;
        self.get_stream_with_max_sse_event_size(uri, session, last_event, auth, headers, largest)
            .await
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last_event: Option<String>,
        _auth: Option<String>,
        headers: Headers,
        largest: usize,
    ) -> Result<Events, Trouble> {
        let events = self
            .with_keys(headers, |client, headers| {
                let (uri, session, last) = (uri.clone(), session.clone(), last_event.clone());
                async move {
                    client
                        .get_stream_with_max_sse_event_size(
                            uri, session, last, None, headers, largest,
                        )
                        .await
                }
            })
            .await?;
        let ear = self.ear.as_ref();
        let ear = ear.filter(|ear| ear.goes_on_from(last_event.as_deref()));
        Ok(match ear {
            Some(ear) => ear.listens(events),
            None => events,
        })
    }
}

pub(crate) fn readable(data: &str) -> Option<ServerJsonRpcMessage> {
    serde_json::from_str(data).ok()
}
