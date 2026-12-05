//! Compatibility input for the legacy PHP ZMQ::SOCKET_PUSH publishers.
//! Messages are already routed: preserve their channel and content as received.
use crate::{valid_channel, AppState, Event};
use serde_json::Value;
use std::{io, net::SocketAddr};
use zeromq::{PullSocket, Socket, SocketRecv};

pub async fn bind(endpoint: &str) -> io::Result<PullSocket> {
    let address: SocketAddr = endpoint
        .strip_prefix("tcp://")
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "ZMQ_BIND must be a loopback TCP endpoint",
            )
        })?
        .parse()
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "ZMQ_BIND must contain a loopback IP and port",
            )
        })?;
    // Legacy publishers have no transport authentication. Keep this input private.
    if !address.ip().is_loopback() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ZMQ_BIND must use a loopback IP",
        ));
    }
    let mut socket = PullSocket::new();
    socket.bind(endpoint).await.map_err(io::Error::other)?;
    Ok(socket)
}

fn decode(message: zeromq::ZmqMessage) -> Result<Event, &'static str> {
    if message.len() != 1 {
        return Err("expected a single JSON frame");
    }
    let frame = message.get(0).ok_or("missing message frame")?;
    if frame.len() > 1024 * 1024 {
        return Err("message exceeds 1 MiB");
    }
    let value: Value = serde_json::from_slice(frame).map_err(|_| "invalid JSON")?;
    let channel = value
        .get("channel")
        .and_then(Value::as_str)
        .ok_or("missing channel")?;
    if !valid_channel(channel) {
        return Err("invalid business channel");
    }
    let content = value.get("content").ok_or("missing content")?;
    Ok(Event {
        channel: channel.to_string(),
        content: content.clone(),
    })
}

pub async fn serve(socket: Option<PullSocket>, state: AppState) -> io::Result<()> {
    let mut shutdown = state.shutdown.subscribe();
    if *shutdown.borrow() {
        return Ok(());
    }
    let Some(mut socket) = socket else {
        let _ = shutdown.changed().await;
        return Ok(());
    };
    loop {
        tokio::select! {
            _ = shutdown.changed() => break,
            message = socket.recv() => {
                let message = message.map_err(io::Error::other)?;
                match decode(message) {
                    Ok(event) => {
                        let channel = event.channel.clone();
                        let subscribers = state.events.send(event).unwrap_or(0);
                        tracing::debug!(%channel, connected_receivers = subscribers, "Legacy ZeroMQ event accepted");
                    }
                    Err(reason) => tracing::warn!(reason, "Legacy ZeroMQ message rejected"),
                }
            }
        }
    }
    socket.close().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn legacy_envelope_preserves_routing_and_content() {
        let content =
            json!({"device_id":699,"channels":["legacy-value"],"traffic_label":"ACCESS_TRAFFIC"});
        let event = decode(
            json!({"channel":"CHANNEL_REAXIUM_SCHOOL_BUSINESS_1","content":content})
                .to_string()
                .into(),
        )
        .unwrap();
        assert_eq!(event.channel, "CHANNEL_REAXIUM_SCHOOL_BUSINESS_1");
        assert_eq!(event.content, content);
    }

    #[test]
    fn invalid_messages_are_rejected() {
        for value in [
            "not JSON",
            "{}",
            r#"{"channel":"arbitrary","content":{}}"#,
            r#"{"channel":"CHANNEL_REAXIUM_SCHOOL_BUSINESS_1"}"#,
        ] {
            assert!(decode(value.to_string().into()).is_err());
        }
    }

    #[tokio::test]
    async fn unauthenticated_listener_cannot_bind_external_interfaces() {
        assert!(bind("tcp://0.0.0.0:5555").await.is_err());
        assert!(bind("tcp://192.168.1.1:5555").await.is_err());
        assert!(bind("ipc:///tmp/dispatcher").await.is_err());
    }
}
