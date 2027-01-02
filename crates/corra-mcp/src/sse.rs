use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{Stream, StreamExt};
use rmcp::RoleClient;
use rmcp::model::ServerJsonRpcMessage;
use rmcp::service::{RxJsonRpcMessage, TxJsonRpcMessage};
use rmcp::transport::Transport;
use rmcp::transport::streamable_http_client::{StreamableHttpClient, StreamableHttpError};
use sse_stream::Sse;
use tokio::sync::mpsc;
use url::Url;

use crate::error::{Error, Result};
use crate::http::{Http, readable};
use crate::net::same_origin;

const FIRST_EVENT: Duration = Duration::from_secs(10);

pub(crate) struct OldSse {
    http: Http,
    send_to: Arc<str>,
    inbox: mpsc::Receiver<ServerJsonRpcMessage>,
    reader: tokio::task::JoinHandle<()>,
}

impl OldSse {
    pub(crate) async fn open(http: Http, server: &Url, largest: usize) -> Result<OldSse> {
        let opening = async {
            let stream = http
                .get_stream_with_max_sse_event_size(
                    server.as_str().into(),
                    None,
                    None,
                    None,
                    Default::default(),
                    largest,
                )
                .await
                .map_err(told)?;
            let mut stream = stream;
            while let Some(event) = stream.next().await {
                let event = event.map_err(|_| broken())?;
                if event.event.as_deref() == Some("endpoint") {
                    return Ok((event.data.unwrap_or_default(), stream));
                }
            }
            Err(broken())
        };
        let (named, stream) = tokio::time::timeout(FIRST_EVENT, opening)
            .await
            .map_err(|_| broken())??;
        let send_to = server.join(named.trim()).map_err(|_| broken())?;
        if !same_origin(&send_to, server) {
            return Err(Error::Blocked(
                "the server wants its messages sent to another host".to_string(),
            ));
        }
        let (outbox, inbox) = mpsc::channel(16);
        Ok(OldSse {
            http,
            send_to: send_to.as_str().into(),
            inbox,
            reader: tokio::spawn(read(stream, outbox)),
        })
    }
}

async fn read<E>(
    mut stream: impl Stream<Item = Result<Sse, E>> + Unpin,
    outbox: mpsc::Sender<ServerJsonRpcMessage>,
) {
    while let Some(Ok(event)) = stream.next().await {
        let Some(message) = event.data.as_deref().and_then(readable) else {
            continue;
        };
        if outbox.send(message).await.is_err() {
            return;
        }
    }
}

fn broken() -> Error {
    Error::Protocol("it doesn't speak the old event stream either".to_string())
}

fn told(error: StreamableHttpError<Error>) -> Error {
    if let StreamableHttpError::Client(error) = error {
        return error;
    }
    broken()
}

impl Transport<RoleClient> for OldSse {
    type Error = Error;

    fn name() -> Cow<'static, str> {
        "http+sse".into()
    }

    fn send(
        &mut self,
        message: TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = Result<()>> + Send + 'static {
        let (http, send_to) = (self.http.clone(), self.send_to.clone());
        async move {
            http.post_message(send_to, message, None, None, Default::default())
                .await
                .map(|_| ())
                .map_err(told)
        }
    }

    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
        self.inbox.recv().await
    }

    async fn close(&mut self) -> Result<()> {
        self.reader.abort();
        Ok(())
    }
}

impl Drop for OldSse {
    fn drop(&mut self) {
        self.reader.abort();
    }
}
