use std::time::Duration;

use corra_proto::ThreadId;
use corra_proto::runner::{HUB_PING_INTERVAL, MAX_MESSAGE};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const SIGNED_OUT: u16 = 4401;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const RETRY_START: Duration = Duration::from_millis(500);
const RETRY_MAX: Duration = Duration::from_secs(15);
const SILENCE_TIMEOUT: Duration = Duration::from_secs(HUB_PING_INTERVAL.as_secs() * 2);

pub(super) enum LinkCmd {
    Call { id: u64, body: Value },
    Close,
}

pub(super) enum LinkKind {
    Opened,
    Slow,
    Unreachable,
    Refused { reason: String },
    Closed,
    Message(FromHub),
    Unsent { id: u64 },
}

pub(super) enum FromHub {
    Reply {
        id: u64,
        ok: Option<Value>,
        err: Option<String>,
    },
    Snapshot(Value),
    Terminal {
        thread: ThreadId,
        line: String,
    },
    Other(String),
}

impl FromHub {
    fn read(text: &str) -> serde_json::Result<FromHub> {
        #[derive(Deserialize)]
        struct Kind {
            t: String,
        }
        #[derive(Deserialize)]
        struct Reply {
            id: u64,
            ok: Option<Value>,
            err: Option<String>,
        }
        #[derive(Deserialize)]
        struct Of {
            thread: ThreadId,
        }
        let kind: Kind = serde_json::from_str(text)?;
        Ok(match kind.t.as_str() {
            "snapshot" => FromHub::Snapshot(serde_json::from_str(text)?),
            "term_output" | "term_exit" => FromHub::Terminal {
                thread: serde_json::from_str::<Of>(text)?.thread,
                line: text.into(),
            },
            "reply" => {
                let Reply { id, ok, err } = serde_json::from_str(text)?;
                FromHub::Reply { id, ok, err }
            }
            _ => FromHub::Other(text.into()),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct LinkId {
    pub client: u64,
    pub link: u64,
}

pub(super) struct LinkEvent {
    pub link: LinkId,
    pub kind: LinkKind,
}

enum ConnectFail {
    Refused(String),
    Unreachable,
}

enum ServeEnd {
    Closed { had_message: bool },
    Refused(String),
    ClientGone,
}

fn app_url(hub: &str) -> String {
    let base = hub.trim_end_matches('/');
    let base = if let Some(r) = base.strip_prefix("https://") {
        format!("wss://{r}")
    } else if let Some(r) = base.strip_prefix("http://") {
        format!("ws://{r}")
    } else {
        base.to_string()
    };
    format!("{base}/app?client=desktop&mobile=0&enc=deflate&news=1")
}

async fn connect(url: &str, token: &str) -> Result<Ws, ConnectFail> {
    let mut req = url
        .into_client_request()
        .map_err(|_| ConnectFail::Unreachable)?;
    let protocols = format!("corra.v1, {token}");
    let value = protocols.parse().map_err(|_| {
        ConnectFail::Refused("The hub can't take this sign-in. Sign in again.".into())
    })?;
    req.headers_mut().insert("sec-websocket-protocol", value);
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    let attempt = tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio_tungstenite::connect_async_tls_with_config(
            req,
            Some(config),
            true,
            Some(crate::tls::hub_ws_connector()),
        ),
    )
    .await;
    match attempt {
        Err(_) => Err(ConnectFail::Unreachable),
        Ok(Ok((ws, _))) => Ok(ws),
        Ok(Err(tokio_tungstenite::tungstenite::Error::Http(resp)))
            if resp.status().as_u16() == 401 =>
        {
            Err(ConnectFail::Refused(
                "The hub refused this sign-in. Sign in again to use it.".into(),
            ))
        }
        Ok(Err(_)) => Err(ConnectFail::Unreachable),
    }
}

type WsSink = futures_util::stream::SplitSink<Ws, Message>;

fn send_event(link: LinkId, events: &mpsc::UnboundedSender<LinkEvent>, kind: LinkKind) -> bool {
    events.send(LinkEvent { link, kind }).is_ok()
}

fn inflated(bytes: &[u8]) -> std::io::Result<String> {
    use std::io::Read;
    let mut text = String::with_capacity(bytes.len() * 4);
    flate2::read::ZlibDecoder::new(bytes)
        .take(MAX_MESSAGE as u64)
        .read_to_string(&mut text)?;
    Ok(text)
}

fn on_text_message(
    link: LinkId,
    text: &str,
    events: &mpsc::UnboundedSender<LinkEvent>,
    opened: &mut bool,
) -> Option<ServeEnd> {
    let msg = match FromHub::read(text) {
        Ok(msg) => msg,
        Err(e) => {
            tracing::warn!("bad hub app message: {e}");
            return None;
        }
    };
    if !*opened {
        *opened = true;
        if !send_event(link, events, LinkKind::Opened) {
            return Some(ServeEnd::ClientGone);
        }
    }
    if !send_event(link, events, LinkKind::Message(msg)) {
        return Some(ServeEnd::ClientGone);
    }
    None
}

fn on_close_frame(
    opened: bool,
    frame: &tokio_tungstenite::tungstenite::protocol::CloseFrame,
) -> ServeEnd {
    if u16::from(frame.code) == SIGNED_OUT {
        ServeEnd::Refused("The hub signed this sign-in out. Sign in again to use it.".into())
    } else {
        ServeEnd::Closed {
            had_message: opened,
        }
    }
}

async fn on_ping(
    sink: &mut WsSink,
    opened: bool,
    payload: tokio_tungstenite::tungstenite::Bytes,
) -> Option<ServeEnd> {
    match sink.send(Message::Pong(payload)).await {
        Ok(()) => None,
        Err(e) => {
            tracing::debug!("sending a hub app pong failed: {e}");
            Some(ServeEnd::Closed {
                had_message: opened,
            })
        }
    }
}

async fn on_ws_frame(
    link: LinkId,
    frame: Option<std::result::Result<Message, tokio_tungstenite::tungstenite::Error>>,
    sink: &mut WsSink,
    events: &mpsc::UnboundedSender<LinkEvent>,
    opened: &mut bool,
) -> Option<ServeEnd> {
    let message = match frame {
        Some(Ok(message)) => message,
        Some(Err(e)) => {
            tracing::debug!("hub app connection ended: {e}");
            return Some(ServeEnd::Closed {
                had_message: *opened,
            });
        }
        None => {
            return Some(ServeEnd::Closed {
                had_message: *opened,
            });
        }
    };
    match message {
        Message::Text(text) => on_text_message(link, &text, events, opened),
        Message::Binary(bytes) => match inflated(&bytes) {
            Ok(text) => on_text_message(link, &text, events, opened),
            Err(e) => {
                tracing::warn!("couldn't unpack a hub app message: {e}");
                None
            }
        },
        Message::Close(frame) => Some(match frame {
            Some(frame) => on_close_frame(*opened, &frame),
            None => ServeEnd::Closed {
                had_message: *opened,
            },
        }),
        Message::Ping(payload) => on_ping(sink, *opened, payload).await,
        Message::Pong(_) | Message::Frame(_) => None,
    }
}

async fn on_call_cmd(
    link: LinkId,
    id: u64,
    mut body: Value,
    sink: &mut WsSink,
    events: &mpsc::UnboundedSender<LinkEvent>,
    opened: bool,
) -> Option<ServeEnd> {
    body["id"] = json!(id);
    if let Err(e) = sink.send(Message::Text(body.to_string().into())).await {
        tracing::debug!("sending a hub app call failed: {e}");
        if !send_event(link, events, LinkKind::Unsent { id }) {
            return Some(ServeEnd::ClientGone);
        }
        return Some(ServeEnd::Closed {
            had_message: opened,
        });
    }
    None
}

async fn on_ws_cmd(
    link: LinkId,
    cmd: Option<LinkCmd>,
    sink: &mut WsSink,
    events: &mpsc::UnboundedSender<LinkEvent>,
    opened: bool,
) -> Option<ServeEnd> {
    match cmd {
        None => Some(ServeEnd::ClientGone),
        Some(LinkCmd::Close) => {
            match tokio::time::timeout(CONNECT_TIMEOUT, sink.close()).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::debug!("closing the hub app connection failed: {e}"),
                Err(_) => tracing::debug!("closing the hub app connection timed out"),
            }
            Some(ServeEnd::ClientGone)
        }
        Some(LinkCmd::Call { id, body }) => on_call_cmd(link, id, body, sink, events, opened).await,
    }
}

async fn serve(
    link: LinkId,
    ws: Ws,
    events: &mpsc::UnboundedSender<LinkEvent>,
    cmds: &mut mpsc::UnboundedReceiver<LinkCmd>,
) -> ServeEnd {
    let (mut sink, mut stream) = ws.split();
    let mut opened = false;
    let mut last_frame = tokio::time::Instant::now();
    loop {
        tokio::select! {
            frame = stream.next() => {
                last_frame = tokio::time::Instant::now();
                if let Some(end) = on_ws_frame(link, frame, &mut sink, events, &mut opened).await {
                    return end;
                }
            }
            cmd = cmds.recv() => {
                if let Some(end) = on_ws_cmd(link, cmd, &mut sink, events, opened).await {
                    return end;
                }
            }
            _ = tokio::time::sleep_until(last_frame + SILENCE_TIMEOUT) => {
                tracing::debug!("the hub app connection sent nothing for too long");
                return ServeEnd::Closed { had_message: opened };
            }
        }
    }
}

async fn wait_retry(
    link: LinkId,
    wait: Duration,
    events: &mpsc::UnboundedSender<LinkEvent>,
    cmds: &mut mpsc::UnboundedReceiver<LinkCmd>,
) -> bool {
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => return true,
            cmd = cmds.recv() => match cmd {
                None | Some(LinkCmd::Close) => return false,
                Some(LinkCmd::Call { id, .. }) => {
                    if events
                        .send(LinkEvent {
                            link,
                            kind: LinkKind::Unsent { id },
                        })
                        .is_err()
                    {
                        return false;
                    }
                }
            },
        }
    }
}

pub(super) async fn run(
    link: LinkId,
    hub_url: String,
    token: String,
    events: mpsc::UnboundedSender<LinkEvent>,
    mut cmds: mpsc::UnboundedReceiver<LinkCmd>,
) {
    let url = app_url(&hub_url);
    let mut backoff = RETRY_START;
    loop {
        match connect(&url, &token).await {
            Ok(ws) => match serve(link, ws, &events, &mut cmds).await {
                ServeEnd::ClientGone => return,
                ServeEnd::Refused(reason) => {
                    if events
                        .send(LinkEvent {
                            link,
                            kind: LinkKind::Refused { reason },
                        })
                        .is_err()
                    {
                        tracing::debug!("the runner stopped before a refused sign-in was reported");
                    }
                    return;
                }
                ServeEnd::Closed { had_message } => {
                    if had_message {
                        backoff = RETRY_START;
                        if events
                            .send(LinkEvent {
                                link,
                                kind: LinkKind::Closed,
                            })
                            .is_err()
                        {
                            return;
                        }
                    } else if events
                        .send(LinkEvent {
                            link,
                            kind: LinkKind::Unreachable,
                        })
                        .is_err()
                    {
                        return;
                    }
                }
            },
            Err(ConnectFail::Refused(reason)) => {
                if events
                    .send(LinkEvent {
                        link,
                        kind: LinkKind::Refused { reason },
                    })
                    .is_err()
                {
                    return;
                }
                return;
            }
            Err(ConnectFail::Unreachable) => {
                if events
                    .send(LinkEvent {
                        link,
                        kind: LinkKind::Unreachable,
                    })
                    .is_err()
                {
                    return;
                }
            }
        }
        if !wait_retry(link, backoff, &events, &mut cmds).await {
            return;
        }
        backoff = (backoff * 2).min(RETRY_MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use corra_proto::app::HubToApp;
    use std::io::Write;

    #[tokio::test]
    async fn a_message_the_hub_compressed_reaches_the_app() {
        let said = HubToApp::Reply {
            id: 7,
            ok: Some(serde_json::json!("x".repeat(5000))),
            err: None,
        };
        let mut packed = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::new(4));
        packed
            .write_all(serde_json::to_string(&said).unwrap().as_bytes())
            .unwrap();
        let packed = packed.finish().unwrap();
        assert!(packed.len() < 1000);
        let text = inflated(&packed).unwrap();
        let (events, mut heard) = mpsc::unbounded_channel();
        let link = LinkId { client: 1, link: 1 };
        assert!(on_text_message(link, &text, &events, &mut false).is_none());
        assert!(matches!(heard.recv().await.unwrap().kind, LinkKind::Opened));
        let LinkKind::Message(got) = heard.recv().await.unwrap().kind else {
            panic!("the message was lost");
        };
        assert!(matches!(
            got,
            FromHub::Reply {
                id: 7,
                ok: Some(_),
                ..
            }
        ));
        assert!(inflated(b"not packed").is_err());
    }
}
